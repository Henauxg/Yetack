//! The Messages block: the messages the user sent to the agent, oldest first with their times,
//! then the prompts the agent has not read yet. The block marks the message being read: at the
//! chat's bottom the latest one on screen, scrolled up the one whose answer shows at the top. A
//! click on a sent message scrolls the chat to it.

use std::path::PathBuf;

use cockpit_app::format;
use cockpit_app::state::sent_messages::{self, SentRow};
use cockpit_app::state::{RevealPlace, send_later};
use cockpit_protocol::{AgentId, ItemId, ScheduledPrompt, WaitingPrompt};
use dioxus::prelude::*;

use crate::connection::{Clock, Cockpit};
use crate::ui::blocks::KEPT_ROWS;
use crate::ui::chat_scroll::InView;

/// The rows of an agent's sent messages.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SentRows {
    agent: AgentId,
    rows: Vec<SentRow>,
}

/// The rows of the agent's sent messages. Parsing their Markdown takes time, so the rows are built
/// again only when a message comes or another agent shows.
fn use_sent_rows(cockpit: Cockpit) -> Memo<Option<SentRows>> {
    let sent = use_memo(move || {
        let state = cockpit.state.read();
        let entry = state.selected()?;
        let items: Vec<ItemId> = entry.transcript.sent_messages().map(|(id, _)| id).collect();
        Some((entry.id(), items))
    });
    use_memo(move || {
        let (agent, _) = sent()?;
        let state = cockpit.state.peek();
        let entry = state.selected().filter(|entry| entry.id() == agent)?;
        let rows = sent_messages::rows(entry);
        Some(SentRows { agent, rows })
    })
}

#[component]
pub fn MessagesBody(
    agent: AgentId,
    folder: PathBuf,
    waiting: Vec<WaitingPrompt>,
    scheduled: Vec<ScheduledPrompt>,
    in_view: Signal<Option<InView>>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let now = now();
    let rows = use_sent_rows(cockpit);
    let marked = use_memo(move || {
        let view = in_view()?;
        let state = cockpit.state.read();
        let entry = state.selected().filter(|entry| entry.id() == view.agent)?;
        entry
            .transcript
            .message_read(view.top, view.bottom, !view.at_bottom)
    });
    let marked = marked();
    let rows = rows()
        .filter(|sent| sent.agent == agent)
        .map(|sent| sent.rows)
        .unwrap_or_default();
    // The list stacks from the bottom, so it opens on the latest messages: its first child is the
    // last row.
    rsx! {
        div { class: "message-list scroll", role: "list", "data-kept-rows": KEPT_ROWS,
            for prompt in scheduled.into_iter().rev() {
                {
                    let text = sent_messages::counted_text(&prompt.text, prompt.image_count, &folder);
                    let meta = send_later::message_meta(&prompt, now);
                    let failed = prompt.failed.is_some();
                    let until = if failed { String::new() } else { format::time_until(prompt.at, now) };
                    rsx! {
                        div { key: "scheduled-{prompt.id.get()}", class: if failed { "message-row scheduled failed" } else { "message-row scheduled" }, role: "listitem",
                            title: "{text}",
                            div { class: "message-entry",
                                span { class: "message-meta",
                                    span { class: "message-when", "{meta}" }
                                    span { "{until}" }
                                }
                                span { class: "message-text", "{text}" }
                            }
                        }
                    }
                }
            }
            for prompt in waiting.into_iter().rev() {
                {
                    let text = sent_messages::counted_text(&prompt.text, prompt.image_count, &folder);
                    let ago = prompt.sent_at.map(|sent_at| format::ago(sent_at, now));
                    rsx! {
                        div { key: "waiting-{prompt.id.get()}", class: "message-row waiting", role: "listitem",
                            title: "{text}",
                            div { class: "message-entry",
                                span { class: "message-meta",
                                    span { "{sent_messages::NOT_READ_YET}" }
                                    if let Some(ago) = ago {
                                        span { "{ago}" }
                                    }
                                }
                                span { class: "message-text", "{text}" }
                            }
                        }
                    }
                }
            }
            for row in rows.into_iter().rev() {
                {
                    let here = marked == Some(row.item);
                    let item = row.item;
                    let sender = row.origin.clone().unwrap_or_else(|| sent_messages::YOU.to_owned());
                    let who = if here { format!("{sender} · in view") } else { sender };
                    let ago = row.sent_at.map(|sent_at| format::ago(sent_at, now));
                    rsx! {
                        div { key: "{item.get()}", class: if here { "message-row in-view" } else { "message-row" }, role: "listitem",
                            button {
                                class: "message-entry message-link",
                                aria_current: if here { "location" } else { "false" },
                                title: message_title(row.origin.as_deref(), &row.text),
                                onclick: move |_| cockpit.update(|state| {
                                    state.ui.reveal_in_chat(agent, item, RevealPlace::Top);
                                }),
                                span { class: "message-meta",
                                    span { "{who}" }
                                    if let Some(ago) = ago {
                                        span { "{ago}" }
                                    }
                                }
                                span { class: "message-text", "{row.text}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A sent message's tooltip: what sent it in the user's place, the text its row holds, then what a
/// click does.
fn message_title(origin: Option<&str>, text: &str) -> String {
    match origin {
        Some(origin) => format!("{origin}\n{text}\nClick to show it in the chat."),
        None => format!("{text}\nClick to show it in the chat."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_tooltip_gives_its_text_then_what_a_click_does() {
        assert_eq!(
            message_title(None, "Fix the parser"),
            "Fix the parser\nClick to show it in the chat."
        );
        assert_eq!(
            message_title(Some("From Deps update"), "Update the dependencies"),
            "From Deps update\nUpdate the dependencies\nClick to show it in the chat."
        );
    }
}
