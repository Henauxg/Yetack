//! The messages of the Messages block: the ones the user sent, then the prompts Claude has not
//! read yet.

use std::path::Path;

use cockpit_protocol::{ItemId, Timestamp};

use super::app_state::AgentEntry;
use super::message_origin;
use crate::format;
use crate::render::{blocks_plain_text, parse_markdown};

/// The characters of a message that its row holds. The row shows a line or two of them.
const SHOWN_CHARS: usize = 400;

/// How many characters of a message's Markdown its row parses: a pasted log can be megabytes long.
const READ_CHARS: usize = 4 * SHOWN_CHARS;

/// Who sent a message the user wrote.
pub const YOU: &str = "You";
/// The line of a message Claude has not read yet.
pub const NOT_READ_YET: &str = "You \u{b7} not read yet";

/// A sent message's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRow {
    pub item: ItemId,
    pub text: String,
    pub sent_at: Option<Timestamp>,
    /// What sent it in the user's place: "From Deps update", "Sent later". `None` for the user.
    pub origin: Option<String>,
}

/// The rows of the agent's sent messages, oldest first. Parsing their Markdown takes time: an app
/// builds them again only when a message comes.
pub fn rows(entry: &AgentEntry) -> Vec<SentRow> {
    let folder = &entry.summary.folder;
    entry
        .transcript
        .sent_messages()
        .map(|(item, message)| SentRow {
            item,
            text: shown_text(&message.text, message.images.len(), folder).unwrap_or_default(),
            sent_at: message.sent_at,
            origin: message.origin.as_ref().map(message_origin::meta),
        })
        .collect()
}

/// The block's one-line summary: "3 sent".
pub fn summary(sent: usize) -> String {
    format!("{sent} sent")
}

/// The text of a prompt Claude has not read yet, whose images the daemon only counts, as a row
/// shows it.
pub fn counted_text(text: &str, image_count: u32, folder: &Path) -> String {
    let image_count = usize::try_from(image_count).unwrap_or(usize::MAX);
    shown_text(text, image_count, folder).unwrap_or_default()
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

#[cfg(test)]
mod tests {
    use super::*;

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
