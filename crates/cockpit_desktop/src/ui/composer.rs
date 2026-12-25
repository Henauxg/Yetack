//! The composer: the shared prompt box (`ui/prompt_box.rs`) for the selected agent, with what only
//! the chat has around it: the quotes, the waiting and scheduled prompts, the slash button, the
//! agent map, the prompt cache timer, Send later, and Send and Stop.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::keymap::Command;
use cockpit_app::state::agent_options::AgentOptions;
use cockpit_app::state::composer::{self, EndButton, STOP_AFTER_SEND};
use cockpit_app::state::product::Product;
use cockpit_app::state::send_later::{self, SEND_LATER};
use cockpit_app::state::sending::{SendingPlace, SendingPrompt};
use cockpit_app::state::{
    PaletteOrigin, Popover, actions, agent_map, harnesses, profiles, waiting_messages,
};
use cockpit_protocol::{AgentId, AgentStatus, Image, PromptDelivery, PromptId, SubagentStatus};
use dioxus::prelude::*;

use crate::bridge::{self, COMPOSER_ID};
use crate::connection::{Clock, Cockpit};
use crate::ui::exited_bar::ExitedBar;
use crate::ui::header::cache_left;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::move_bar::MoveBar;
use crate::ui::palette::Palette;
use crate::ui::presence::Presence;
use crate::ui::prompt_box::{PromptBox, PromptTarget};
use crate::ui::prompt_menus::{
    AgentModeMenu, AgentModelMenu, AgentOptionsMenu, AgentOwnModeMenu, ModePick, ModelPick,
};
use crate::ui::quotes::{QuoteRows, chat_is_wide};
use crate::ui::send_later::SendLaterMenu;
use crate::ui::waiting_prompts::WaitingPrompts;

fn placeholder(status: AgentStatus, program: Product, commands: bool) -> String {
    let speaker = program.speaker();
    let harness = program.harness();
    match status {
        AgentStatus::NeedsYou => {
            let named = program.named();
            format!("Answer above, or tell {named} what to do instead")
        }
        AgentStatus::Working if !harnesses::steers(harness) => {
            format!("{speaker} reads this {}.", harnesses::read_moment(harness))
        }
        AgentStatus::Working => format!(
            "{speaker} reads this {}. Alt+Enter waits for the turn to end.",
            harnesses::read_moment(harness)
        ),
        AgentStatus::Idle if commands => {
            "Ask for a change. Type / for commands and skills.".to_owned()
        }
        AgentStatus::Idle => "Ask for a change.".to_owned(),
        AgentStatus::Exited => "Resume the agent to send a message".to_owned(),
    }
}

fn end_label(end: EndButton) -> &'static str {
    match end {
        EndButton::Stop => "Stop the agent",
        EndButton::SendNow | EndButton::Send => "Send the message",
    }
}

/// `stop_refusal`: why Stop can stop nothing.
fn end_title(end: EndButton, program: Product, stop_refusal: Option<String>) -> String {
    match end {
        EndButton::Stop => stop_refusal.unwrap_or_else(|| end_label(end).to_owned()),
        EndButton::SendNow if !harnesses::steers(program.harness()) => {
            "Send the message (Enter). It waits for the turn to end.".to_owned()
        }
        EndButton::SendNow => format!(
            "{} (Enter). Alt+Enter queues it until the turn ends.",
            waiting_messages::send_now_title(program)
        ),
        EndButton::Send => "Send the message (Enter)".to_owned(),
    }
}

#[component]
pub fn Composer() -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    // The agent the button sent to in the last `STOP_AFTER_SEND`, and the number of that send, so
    // that the timer of an earlier send does not cut a later send's second short.
    let mut just_sent = use_signal(|| None::<(AgentId, u32)>);
    let mut sends = use_signal(|| 0_u32);
    // The "Send later" menu gives the focus back to the message as it closes, after a pick or Esc.
    let later_shown = use_memo(move || {
        matches!(
            cockpit.state.read().ui.popover,
            Some(Popover::SendLater { .. })
        )
    });
    let mut was_shown = use_hook(|| CopyValue::new(false));
    use_effect(move || {
        let shown = later_shown();
        if *was_shown.peek() && !shown {
            bridge::focus_field_from(COMPOSER_ID, ".send-later-menu");
        }
        was_shown.set(shown);
    });
    let state = cockpit.state.read();
    let drafts = cockpit.drafts.read();
    let Some(entry) = state.selected() else {
        return rsx! {};
    };
    let agent = entry.id();
    let summary = &entry.summary;
    let status = profiles::turn_status(summary);
    let draft = drafts.draft(agent).cloned().unwrap_or_default();
    let popover = state.ui.popover;
    let exited = status == AgentStatus::Exited;
    // Right after a send, the button looks off without being `disabled`: a disabled button that
    // takes the second click of a double click takes the focus off the text area.
    // An idle agent rests too: its Working status may arrive after the second click.
    let resting = draft.is_empty() && just_sent().is_some_and(|(sent_to, _)| sent_to == agent);
    let end = if resting {
        EndButton::Send
    } else {
        EndButton::new(status, &draft)
    };
    let stop_refusal = composer::stop_refusal(&state, agent);
    let cannot_stop = end == EndButton::Stop && stop_refusal.is_some();
    let (cache_text, cache_low) = cache_left(summary.cache_expires_at, now());
    let cache_short = match summary
        .cache_expires_at
        .and_then(|moment| format::minutes_until(moment, now()))
    {
        Some(minutes) => format!("{minutes}m"),
        None => "cold".to_owned(),
    };
    let model = summary.model.clone();
    let effort = summary.effort;
    let mode = summary.mode;
    let harness = summary.harness;
    let program = Product::of_summary(&state, summary);
    let options = AgentOptions::of(&state, agent).map(Rc::new);
    let commands = actions::has_commands(&state, agent);
    let menu_name = actions::menu_name(commands);
    let can_send = !exited && !draft.is_empty();
    let title = summary.title.clone();
    let map_status = entry.details.loaded().and_then(agent_map::live_status);
    let map_keys = state.prefs.keys.shown(Command::AgentMap);
    let map_label = match map_status {
        Some(SubagentStatus::NeedsYou) => {
            format!("Agent map: a subagent waits for you ({map_keys})")
        }
        Some(_) => format!("Agent map: subagents running ({map_keys})"),
        None => format!("Agent map ({map_keys})"),
    };
    let waiting = entry.waiting_prompts().to_vec();
    let scheduled = entry.scheduled_prompts().to_vec();
    let later_open = popover == Some(Popover::SendLater { agent });
    let hold = entry.message_hold();
    let waiting_images: BTreeMap<PromptId, Vec<Arc<Image>>> = waiting
        .iter()
        .filter_map(|prompt| {
            let images = entry.sending.waiting_images(prompt.id)?;
            Some((prompt.id, images.to_vec()))
        })
        .collect();
    let sending: Vec<SendingPrompt> = entry
        .sending
        .in_place(SendingPlace::Waiting)
        .cloned()
        .collect();
    rsx! {
        div { class: "composer-wrap",
            div { class: "composer-column",
                if let Some(Popover::Palette(origin)) = popover {
                    Palette { agent, origin }
                }
                Presence { open: popover == Some(Popover::Model),
                    if let Some(options) = options.clone() {
                        AgentOptionsMenu { agent, program, options }
                    } else {
                        AgentModelMenu { agent, model: model.clone(), effort }
                    }
                }
                Presence { open: popover == Some(Popover::Mode),
                    if let Some(options) = options.clone() {
                        AgentOwnModeMenu { agent, program, options }
                    } else {
                        AgentModeMenu { agent, harness, mode }
                    }
                }
                Presence { open: later_open,
                    SendLaterMenu { agent }
                }
                MoveBar {}
                ExitedBar {}
                WaitingPrompts { agent, prompts: waiting, sending, scheduled, hold, images: waiting_images }
                PromptBox {
                    target: PromptTarget::Composer(agent),
                    placeholder: placeholder(status, program, commands),
                    aria_label: format!("Message {title}"),
                    rows: 2,
                    disabled: exited,
                    model: match options.clone() {
                        Some(options) => ModelPick::Options { options },
                        None => ModelPick::Agent { agent, model, effort },
                    },
                    mode: match options {
                        Some(options) => ModePick::Options { options },
                        None => ModePick::Agent { harness, mode },
                    },
                    head: rsx! {
                        if !draft.quotes.is_empty() {
                            QuoteRows { agent, quotes: draft.quotes.clone(), wide: chat_is_wide(&state, agent) }
                        }
                    },
                    tools_start: rsx! {
                        button {
                            class: if popover == Some(Popover::Palette(PaletteOrigin::Button)) { "icon-button small active" } else { "icon-button small" },
                            aria_label: menu_name,
                            title: menu_name,
                            onclick: move |_| cockpit.change_with_drafts(|state, drafts| actions::toggle_palette(state, drafts, agent)),
                            Icon { kind: if commands { IconKind::Slash } else { IconKind::Dots }, size: 16 }
                        }
                        button {
                            class: "icon-button small map-button",
                            aria_label: "{map_label}",
                            title: "{map_label}",
                            onclick: move |_| cockpit.update(agent_map::toggle),
                            Icon { kind: IconKind::Map, size: 16 }
                            if let Some(status) = map_status {
                                span { class: "live-dot {format::subagent_status_class(status)}", aria_hidden: true }
                            }
                        }
                        if harnesses::has_cache_timer(harness) {
                            span {
                                class: if cache_low { "cache-timer warning" } else { "cache-timer" },
                                title: "Prompt cache: {cache_text}",
                                Icon { kind: IconKind::Clock, size: 14 }
                                span { "{cache_short}" }
                            }
                        }
                    },
                    tools_end: rsx! {
                        button {
                            class: if later_open { "icon-button later-chevron active" } else { "icon-button later-chevron" },
                            aria_label: SEND_LATER,
                            aria_expanded: later_open,
                            title: "{SEND_LATER}: pick when the message goes. The server sends it, even with this app closed.",
                            onclick: move |_| cockpit.update(|state| send_later::toggle(state, agent, SystemTime::now())),
                            Icon { kind: IconKind::ChevronUp, size: 14 }
                        }
                        // One button, so that it changes in place rather than another appearing.
                        button {
                            class: match (end, resting) {
                                (EndButton::Stop, _) if cannot_stop => "send-button stop resting",
                                (EndButton::Stop, _) => "send-button stop",
                                (_, true) => "send-button resting",
                                (_, false) => "send-button",
                            },
                            aria_label: end_label(end),
                            title: end_title(end, program, stop_refusal),
                            disabled: end == EndButton::Send && !can_send && !resting,
                            aria_disabled: resting || cannot_stop,
                            oncontextmenu: move |event| {
                                event.prevent_default();
                                cockpit.update(|state| send_later::open(state, agent, SystemTime::now()));
                            },
                            onclick: move |_| {
                                if resting {
                                    bridge::focus_field(COMPOSER_ID);
                                    return;
                                }
                                if cannot_stop {
                                    return;
                                }
                                if end == EndButton::Stop {
                                    cockpit.change(|state| actions::interrupt(state, agent));
                                    return;
                                }
                                let send = sends().wrapping_add(1);
                                sends.set(send);
                                just_sent.set(Some((agent, send)));
                                cockpit.change_with_drafts(|state, drafts| actions::send_prompt(state, drafts, agent, None, PromptDelivery::Steer));
                                // A key pressed next goes to the text, not to a button that may stop the agent.
                                bridge::focus_field(COMPOSER_ID);
                                spawn(async move {
                                    tokio::time::sleep(STOP_AFTER_SEND).await;
                                    if *just_sent.peek() == Some((agent, send)) {
                                        just_sent.set(None);
                                    }
                                });
                            },
                            span { class: "stop-square", aria_hidden: true }
                            span { class: "send-glyph", aria_hidden: true,
                                Icon { kind: IconKind::Send, size: 16 }
                            }
                        }
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_composer_names_who_reads_the_message_and_when() {
        let working = |program| placeholder(AgentStatus::Working, program, true);

        assert_eq!(
            working(Product::ClaudeCode),
            "Claude reads this at its next step. Alt+Enter waits for the turn to end."
        );
        assert_eq!(
            working(Product::Codex),
            "Codex reads this at once. Alt+Enter waits for the turn to end."
        );
        assert_eq!(
            end_title(EndButton::SendNow, Product::Codex, None),
            "Send now: Codex reads it at once (Enter). Alt+Enter queues it until the turn ends."
        );
    }

    #[test]
    fn a_stop_that_is_off_says_why() {
        let title = |refusal: Option<&str>| {
            let refusal = refusal.map(str::to_owned);
            end_title(EndButton::Stop, Product::Opencode, refusal)
        };

        assert_eq!(title(None), "Stop the agent");
        assert_eq!(title(Some("It cannot stop.")), "It cannot stop.");
    }

    #[test]
    fn a_program_without_commands_gets_no_word_of_them() {
        let idle = |commands| placeholder(AgentStatus::Idle, Product::Codex, commands);

        assert_eq!(idle(false), "Ask for a change.");
        assert_eq!(
            idle(true),
            "Ask for a change. Type / for commands and skills."
        );
    }
}
