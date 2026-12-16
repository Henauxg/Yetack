//! The Messages block: the messages the user sent to the agent, oldest first with their times,
//! then the prompts Claude has not read yet. The block marks the message being read: at the chat's
//! bottom the latest one on screen, scrolled up the one whose answer shows at the top. A click on a
//! sent message scrolls the chat to it.

use std::path::{Path, PathBuf};

use cockpit_app::format;
use cockpit_app::render::{blocks_plain_text, parse_markdown};
use cockpit_app::state::{RevealPlace, message_origin, send_later};
use cockpit_protocol::{AgentId, ItemId, ScheduledPrompt, Timestamp, WaitingPrompt};
use dioxus::prelude::*;

use crate::connection::{Clock, Cockpit};
use crate::ui::blocks::KEPT_ROWS;
use crate::ui::chat_scroll::InView;

/// The characters of a message that its row holds. The row shows one line of them.
const SHOWN_CHARS: usize = 400;

/// How many characters of a message's Markdown its row parses: a pasted log can be megabytes long.
const READ_CHARS: usize = 4 * SHOWN_CHARS;

/// A sent message's row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SentRow {
    item: ItemId,
    text: String,
    sent_at: Option<Timestamp>,
    /// What sent it in the user's place: "From Deps update", "Sent later". `None` for the user.
    origin: Option<String>,
}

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
        let folder = &entry.summary.folder;
        let rows = entry
            .transcript
            .sent_messages()
            .map(|(item, message)| SentRow {
                item,
                text: shown_text(&message.text, message.images.len(), folder).unwrap_or_default(),
                sent_at: message.sent_at,
                origin: message.origin.as_ref().map(message_origin::meta),
            })
            .collect();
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
                    let image_count = usize::try_from(prompt.image_count).unwrap_or(usize::MAX);
                    let text = shown_text(&prompt.text, image_count, &folder).unwrap_or_default();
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
                    let image_count = usize::try_from(prompt.image_count).unwrap_or(usize::MAX);
                    let text = shown_text(&prompt.text, image_count, &folder).unwrap_or_default();
                    let ago = prompt.sent_at.map(|sent_at| format::ago(sent_at, now));
                    rsx! {
                        div { key: "waiting-{prompt.id.get()}", class: "message-row waiting", role: "listitem",
                            title: "{text}",
                            div { class: "message-entry",
                                span { class: "message-meta",
                                    span { "You · not read yet" }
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
                    let sender = row.origin.clone().unwrap_or_else(|| "You".to_owned());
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

/// A message's text without its Markdown, on one line and cut to what a line can show, or its
/// images' count when it has no text. Markdown that shows no text, such as `---`, shows as
/// written. `folder` is the agent's folder, which the chat's bubble also parses with.
fn shown_text(text: &str, image_count: usize, folder: &Path) -> Option<String> {
    let markdown: String = text.chars().take(READ_CHARS).collect();
    let plain = blocks_plain_text(&parse_markdown(&markdown, folder));
    let line: Option<String> = [plain.as_str(), markdown.as_str()]
        .into_iter()
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|line| !line.is_empty());
    if let Some(line) = line {
        if line.chars().count() <= SHOWN_CHARS {
            return Some(line);
        }
        let mut cut: String = line.chars().take(SHOWN_CHARS - 1).collect();
        cut.push('\u{2026}');
        return Some(cut);
    }
    (image_count > 0).then(|| format::count(image_count, "image", "images"))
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

    #[test]
    fn a_row_shows_the_text_without_markdown_cut_or_the_images_count() {
        let shown = |text: &str, images| shown_text(text, images, Path::new("/work"));
        let long = "é".repeat(READ_CHARS);

        assert_eq!(
            shown("Fix it:\n\n- count from **1**\n- test `parse`\n", 1),
            Some("Fix it: count from 1 test parse".to_owned())
        );
        assert_eq!(
            shown(&long, 0),
            Some(format!("{}\u{2026}", "é".repeat(SHOWN_CHARS - 1))),
            "a cut text ends with an ellipsis, for the tooltip"
        );
        assert_eq!(
            shown(&"é".repeat(SHOWN_CHARS), 0),
            Some("é".repeat(SHOWN_CHARS)),
            "a text that fits is not cut"
        );
        assert_eq!(shown(" ", 2), Some("2 images".to_owned()));
        assert_eq!(shown("", 0), None);
        assert_eq!(shown("---", 0), Some("---".to_owned()));
        assert_eq!(
            shown("[1]: https://example.org", 1),
            Some("[1]: https://example.org".to_owned())
        );
    }
}
