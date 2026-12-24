//! An agent's unsent message as an app keeps it on disk, so that it outlives the app: its text and
//! its quotes with their comments. Its images are left out: they can take megabytes.

use cockpit_protocol::AgentId;
use serde::{Deserialize, Serialize};

use super::drafts::{Draft, Drafts};
use super::quotes::{self, Passage};
use crate::prefs::CommentPlacement;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDraft {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<SavedQuote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedQuote {
    pub passage: Passage,
    pub comment: String,
}

/// `agent`'s message, with the comment being written, or `None` when there is nothing to keep.
pub fn saved(drafts: &Drafts, agent: AgentId) -> Option<SavedDraft> {
    let draft = drafts.draft(agent);
    // Added to a copy: the field stays open.
    let mut kept = Drafts::default();
    kept.quote_editor = drafts
        .quote_editor
        .clone()
        .filter(|editor| editor.agent == agent && !editor.text.trim().is_empty());
    if let Some(draft) = draft {
        *kept.draft_mut(agent) = Draft {
            text: draft.text.clone(),
            images: Vec::new(),
            quotes: draft.quotes.clone(),
        };
    }
    quotes::commit(&mut kept, CommentPlacement::default());
    let kept = kept.draft(agent).filter(|draft| !draft.is_empty())?;
    Some(SavedDraft {
        text: kept.text.clone(),
        quotes: kept
            .quotes
            .iter()
            .map(|quote| SavedQuote {
                passage: quote.passage.clone(),
                comment: quote.comment.clone(),
            })
            .collect(),
    })
}

/// Puts a kept message back in `agent`'s composer. Its comments take `placement`.
pub fn restore(
    drafts: &mut Drafts,
    agent: AgentId,
    saved: SavedDraft,
    placement: CommentPlacement,
) {
    for quote in saved.quotes {
        quotes::start(drafts, agent, quote.passage);
        quotes::type_comment(drafts, quote.comment);
        quotes::commit(drafts, placement);
    }
    drafts.draft_mut(agent).text = saved.text;
    drafts.draft_written(agent);
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Base64, Image, ImageMediaType, ItemId};

    use super::*;
    use crate::state::quotes::{QuoteAnchor, QuotePlace};
    use crate::state::utf16_offset::Utf16Offset;

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn passage(item: u32) -> Passage {
        Passage {
            anchor: QuotePlace::Chat(QuoteAnchor {
                item: ItemId::new(item),
                start: Utf16Offset::new(0),
                end: Utf16Offset::new(4),
            }),
            raw: "tide".to_owned(),
            text: "tide".to_owned(),
            code: false,
        }
    }

    #[test]
    fn a_message_comes_back_with_its_quotes_and_the_comment_being_written() {
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = "And add a test.".to_owned();
        quotes::start(&mut drafts, agent(), passage(9));
        quotes::type_comment(&mut drafts, "In its own commit.".to_owned());
        quotes::commit(&mut drafts, CommentPlacement::Hidden);
        quotes::start(&mut drafts, agent(), passage(3));
        quotes::type_comment(&mut drafts, "Compute".to_owned());

        let kept = saved(&drafts, agent()).unwrap();
        let mut back = Drafts::default();
        restore(&mut back, agent(), kept.clone(), CommentPlacement::Hidden);

        let draft = back.draft(agent()).unwrap();
        let comments: Vec<&str> = draft.quotes.iter().map(|quote| &*quote.comment).collect();
        assert_eq!(comments, ["Compute", "In its own commit."]);
        assert_ne!(draft.quotes[0].id, draft.quotes[1].id);
        assert_eq!(draft.text, "And add a test.");
        assert_eq!(back.composer_writes(agent()), 1, "the field shows it");
        assert_eq!(saved(&back, agent()), Some(kept));
        assert!(drafts.quote_editor.is_some(), "the field stays open");
    }

    #[test]
    fn an_empty_message_and_images_alone_are_not_kept() {
        let mut drafts = Drafts::default();
        assert_eq!(saved(&drafts, agent()), None);

        drafts.draft_mut(agent()).images = vec![Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(b"shot"),
        }];
        quotes::start(&mut drafts, agent(), passage(3));

        assert_eq!(saved(&drafts, agent()), None);
    }
}
