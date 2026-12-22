//! Claude's Markdown, as the shared parser reads it.

use std::path::PathBuf;
use std::sync::Arc;

use cockpit_app::render::{self, Block, FileRef, Inline};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use super::growing::use_growing;
use crate::phone::Phone;
use crate::platform::Platform;

/// The blocks of a file drawn at once, about three screens of a phone, and those each pause adds.
const FIRST_BLOCKS: usize = 40;
const MORE_BLOCKS: usize = 40;

/// The agent whose files the links of a text open.
#[derive(Clone, Copy)]
struct LinksOf(AgentId);

/// The Markdown parses here: a component draws again only when its text changes, so the other
/// messages of a chat that grows are not parsed again.
#[component]
pub fn Markdown(agent: AgentId, markdown: String, folder: PathBuf) -> Element {
    let blocks = render::parse_markdown(&markdown, &folder);
    rsx! {
        MarkdownBlocks { agent, blocks: Arc::new(blocks) }
    }
}

/// Markdown parsed already.
#[component]
pub fn MarkdownBlocks(agent: AgentId, blocks: Arc<Vec<Block>>) -> Element {
    use_context_provider(|| LinksOf(agent));
    rsx! {
        div { class: "markdown",
            for block in blocks.iter().cloned() {
                BlockView { block }
            }
        }
    }
}

/// The blocks of a file, the first ones at once and the others after them.
#[component]
pub fn LongMarkdown(agent: AgentId, blocks: Arc<Vec<Block>>) -> Element {
    let drawn = use_growing(blocks.len(), FIRST_BLOCKS, MORE_BLOCKS);
    use_context_provider(|| LinksOf(agent));
    rsx! {
        div { class: "markdown",
            for (at , block) in blocks.iter().take(drawn).cloned().enumerate() {
                BlockView { key: "{at}", block }
            }
        }
    }
}

#[component]
fn BlockView(block: Block) -> Element {
    match block {
        Block::Heading { level, content } => {
            let class = format!("md-heading md-h{}", level.min(3));
            rsx! {
                p { class, Inlines { inlines: content } }
            }
        }
        Block::Paragraph(content) => rsx! {
            p { Inlines { inlines: content } }
        },
        Block::List { start, items } => rsx! {
            div { class: "md-list",
                for (at , item) in (0_u64..).zip(items) {
                    div { class: "md-list-item",
                        span { class: "list-marker",
                            match start {
                                Some(first) => rsx! { "{first.saturating_add(at)}." },
                                None => rsx! { "•" },
                            }
                        }
                        div { class: "md-list-body",
                            for block in item {
                                BlockView { block }
                            }
                        }
                    }
                }
            }
        },
        Block::Code { code, .. } => rsx! {
            pre { class: "md-code", "{code}" }
        },
        Block::Table { head, rows } => rsx! {
            div { class: "md-table-wrap",
                table { class: "md-table",
                    thead {
                        tr {
                            for cell in head {
                                th { Inlines { inlines: cell } }
                            }
                        }
                    }
                    tbody {
                        for row in rows {
                            tr {
                                for cell in row {
                                    td { Inlines { inlines: cell } }
                                }
                            }
                        }
                    }
                }
            }
        },
        Block::Quote(blocks) => rsx! {
            blockquote { class: "md-quote",
                for block in blocks {
                    BlockView { block }
                }
            }
        },
        Block::Rule => rsx! {
            hr { class: "md-rule" }
        },
    }
}

#[component]
fn Inlines(inlines: Vec<Inline>) -> Element {
    rsx! {
        for inline in inlines {
            InlineView { inline }
        }
    }
}

#[component]
fn InlineView(inline: Inline) -> Element {
    match inline {
        Inline::Text(text) => rsx! { "{text}" },
        Inline::Code(code) => rsx! {
            code { class: "inline-code", "{code}" }
        },
        Inline::Strong(inner) => rsx! {
            strong { Inlines { inlines: inner } }
        },
        Inline::Emphasis(inner) => rsx! {
            em { Inlines { inlines: inner } }
        },
        Inline::Strikethrough(inner) => rsx! {
            s { Inlines { inlines: inner } }
        },
        Inline::Link { url, content } => rsx! {
            WebLink { url, content }
        },
        Inline::File(file) => rsx! {
            FileLink { file }
        },
        Inline::Image { alt, .. } => rsx! {
            span { class: "md-image", "{alt}" }
        },
        Inline::LineBreak => rsx! {
            br {}
        },
        Inline::Task { done } => rsx! {
            span { class: "md-task", if done { "☑ " } else { "☐ " } }
        },
    }
}

/// A file's name that opens the file, on its line when it names one. No button: a selection of the
/// text could not go through one.
#[component]
fn FileLink(file: FileRef) -> Element {
    let phone: Phone = use_context();
    let LinksOf(agent) = use_context();
    let FileRef { text, path, line } = file;
    let open = use_callback(move |()| {
        let path = PathBuf::from(&path);
        phone.update(|state, own| own.open_file(state, agent, path, line));
    });
    rsx! {
        span {
            class: "file-link",
            role: "link",
            tabindex: 0,
            onclick: move |_| open.call(()),
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Enter {
                    open.call(());
                }
            },
            "{text}"
        }
    }
}

/// A link that opens in the browser, or says why it cannot.
#[component]
fn WebLink(url: String, content: Vec<Inline>) -> Element {
    let platform: Platform = use_context();
    let mut refused = use_signal(|| false);
    let open = move |_| {
        if let Err(error) = platform.open_url(&url) {
            tracing::warn!("cannot open a link: {error}");
            refused.set(true);
        }
    };
    rsx! {
        button { class: "md-link", r#type: "button", onclick: open,
            Inlines { inlines: content }
        }
        if refused() {
            span { class: "md-link-refused", " (cannot open)" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::growing::testing::first_edits;

    #[test]
    fn a_long_file_draws_a_part_at_a_time() {
        let draws = |count: usize| {
            let block = Block::Paragraph(vec![Inline::Text("A line.".to_owned())]);
            let props = LongMarkdownProps {
                agent: AgentId::new(1),
                blocks: Arc::new(vec![block; count]),
            };
            first_edits(LongMarkdown, props)
        };

        assert_eq!(draws(2_000), draws(FIRST_BLOCKS));
        assert!(draws(2) < draws(FIRST_BLOCKS));
    }
}
