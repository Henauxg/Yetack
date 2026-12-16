//! Claude's Markdown, as the shared parser reads it.

use std::path::PathBuf;

use cockpit_app::render::{self, Block, Inline};
use dioxus::prelude::*;

use crate::platform::Platform;

/// The Markdown parses here: a component draws again only when its text changes, so the other
/// messages of a chat that grows are not parsed again.
#[component]
pub fn Markdown(markdown: String, folder: PathBuf) -> Element {
    let blocks = render::parse_markdown(&markdown, &folder);
    rsx! {
        div { class: "markdown",
            for block in blocks {
                BlockView { block }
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
        // The phone has no file view yet: a file shows as its name.
        Inline::File(file) => rsx! {
            span { class: "file-link", "{file.text}" }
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
