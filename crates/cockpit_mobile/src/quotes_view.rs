//! The passages of the chat the message will quote, as the agent's page draws them: their numbers
//! in the text, their rows in the composer, and the field of a comment.

use std::collections::BTreeSet;

use cockpit_app::prefs::CommentPlacement;
use cockpit_app::state::quotes::{self, EditorTarget, Opening, Passage, Quote, QuoteId};
use cockpit_app::state::{Drafts, Utf16Offset};
use cockpit_protocol::{AgentId, ItemId};
use serde::Serialize;

/// A passage the page's script marks. Field names are serde's names for the script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mark {
    /// Names the mark's number on the page: by its passage, so that the number stays the same
    /// element once the comment makes a quote of it.
    pub key: String,
    /// `None` for a passage whose comment is being written, which is no quote yet.
    pub quote: Option<QuoteId>,
    pub number: usize,
    pub item: ItemId,
    pub start: Utf16Offset,
    pub end: Utf16Offset,
    pub raw: String,
    /// The comment field is on it.
    pub editing: bool,
}

/// A quote's row in the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteRow {
    pub id: QuoteId,
    pub number: usize,
    pub passage: String,
    pub comment: String,
}

/// The field of a comment, in the composer's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentField {
    pub opening: Opening,
    pub number: usize,
    pub passage: String,
    /// The comment as typed so far, which a field drawn again starts with.
    pub text: String,
    /// It changes a quote's comment. Otherwise it adds a quote.
    pub edits: bool,
}

fn quotes_of(drafts: &Drafts, agent: AgentId) -> &[Quote] {
    drafts
        .draft(agent)
        .map(|draft| draft.quotes.as_slice())
        .unwrap_or_default()
}

/// How many of `quotes` come before `passage`, or at its place.
fn place(quotes: &[Quote], passage: &Passage) -> usize {
    quotes.partition_point(|quote| quote.passage.anchor <= passage.anchor)
}

/// `agent`'s quotes and the passage being commented, in the chat's order, with the numbers they
/// have once the comment is added.
pub fn marks(drafts: &Drafts, agent: AgentId) -> Vec<Mark> {
    let quotes = quotes_of(drafts, agent);
    let target = editor_target(drafts, agent);
    let mark = |quote: Option<QuoteId>, passage: &Passage, editing: bool| Mark {
        key: String::new(),
        quote,
        number: 0,
        item: passage.anchor.item,
        start: passage.anchor.start,
        end: passage.anchor.end,
        raw: passage.raw.clone(),
        editing,
    };
    let mut marks: Vec<Mark> = quotes
        .iter()
        .map(|quote| {
            let editing = target == Some(&EditorTarget::Existing(quote.id));
            mark(Some(quote.id), &quote.passage, editing)
        })
        .collect();
    if let Some(EditorTarget::New(passage)) = target {
        marks.insert(place(quotes, passage), mark(None, passage, true));
    }
    let mut keys = BTreeSet::new();
    for (index, mark) in marks.iter_mut().enumerate() {
        mark.number = quotes::number(index);
        let passage = format!(
            "{}-{}-{}",
            mark.item.get(),
            mark.start.get(),
            mark.end.get()
        );
        // Two quotes can be of one passage.
        mark.key = (1..)
            .map(|copy| format!("{passage}-{copy}"))
            .find(|key| keys.insert(key.clone()))
            .unwrap_or_default();
    }
    marks
}

/// The quotes `agent`'s message will carry.
pub fn rows(drafts: &Drafts, agent: AgentId) -> Vec<QuoteRow> {
    quotes_of(drafts, agent)
        .iter()
        .enumerate()
        .map(|(index, quote)| QuoteRow {
            id: quote.id,
            number: quotes::number(index),
            passage: quote.passage.text.trim().to_owned(),
            comment: quote.comment.clone(),
        })
        .collect()
}

fn editor_target(drafts: &Drafts, agent: AgentId) -> Option<&EditorTarget> {
    let editor = drafts.quote_editor.as_ref()?;
    (editor.agent == agent).then_some(&editor.target)
}

/// The comment field while it is open on a passage of `agent`'s chat.
pub fn field(drafts: &Drafts, agent: AgentId) -> Option<CommentField> {
    let quotes = quotes_of(drafts, agent);
    let editor = drafts.quote_editor.as_ref()?;
    let (index, passage) = match editor_target(drafts, agent)? {
        EditorTarget::New(passage) => (place(quotes, passage), passage),
        EditorTarget::Existing(id) => {
            let index = quotes.iter().position(|quote| quote.id == *id)?;
            (index, &quotes.get(index)?.passage)
        }
    };
    Some(CommentField {
        opening: editor.opening,
        number: quotes::number(index),
        passage: passage.text.trim().to_owned(),
        text: editor.text.clone(),
        edits: matches!(editor.target, EditorTarget::Existing(_)),
    })
}

/// The entry that holds the passage whose comment is being written.
pub fn commented_item(drafts: &Drafts, agent: AgentId) -> Option<ItemId> {
    let mark = marks(drafts, agent).into_iter().find(|mark| mark.editing)?;
    Some(mark.item)
}

/// Opens the comment field on a passage just selected.
pub fn reply(drafts: &mut Drafts, agent: AgentId, passage: Passage) {
    keep_typed(drafts);
    quotes::start(drafts, agent, passage);
}

/// Opens the comment field on the comment of a quote.
pub fn edit(drafts: &mut Drafts, agent: AgentId, id: QuoteId) {
    if editor_target(drafts, agent) == Some(&EditorTarget::Existing(id)) {
        return;
    }
    keep_typed(drafts);
    quotes::edit(drafts, agent, id);
}

/// Adds the quote, or saves the comment. The phone has no room for a note beside a passage.
pub fn save(drafts: &mut Drafts) {
    quotes::commit(drafts, CommentPlacement::Hidden);
}

/// Closes `agent`'s comment field and keeps what is typed, as the phone's back does: it is too
/// easy to press to lose a comment. The field's own cross drops it.
pub fn leave(drafts: &mut Drafts, agent: AgentId) {
    if editor_target(drafts, agent).is_some() {
        keep_typed(drafts);
        quotes::cancel(drafts, Some(agent));
    }
}

/// Saves the comment being written before the field closes or opens on another passage. A passage
/// just selected with no comment yet makes no quote.
fn keep_typed(drafts: &mut Drafts) {
    let keeps = drafts.quote_editor.as_ref().is_some_and(|editor| {
        matches!(editor.target, EditorTarget::Existing(_)) || !editor.text.trim().is_empty()
    });
    if keeps {
        save(drafts);
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::quotes::QuoteAnchor;

    use super::*;

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn passage(item: u32, text: &str) -> Passage {
        Passage {
            anchor: QuoteAnchor {
                item: ItemId::new(item),
                start: Utf16Offset::new(4),
                end: Utf16Offset::new(4 + text.len()),
            },
            raw: text.to_owned(),
            text: text.to_owned(),
            code: false,
        }
    }

    fn add(drafts: &mut Drafts, item: u32, text: &str, comment: &str) {
        reply(drafts, agent(), passage(item, text));
        quotes::type_comment(drafts, comment.to_owned());
        save(drafts);
    }

    fn numbers(drafts: &Drafts) -> Vec<(usize, String, bool)> {
        let marks = marks(drafts, agent()).into_iter();
        marks
            .map(|mark| (mark.number, mark.raw, mark.editing))
            .collect()
    }

    #[test]
    fn a_passage_being_commented_takes_its_number_in_the_chats_order() {
        let mut drafts = Drafts::default();
        add(&mut drafts, 9, "the same cache", "In its own commit.");

        reply(&mut drafts, agent(), passage(3, "at start-up"));

        assert_eq!(
            numbers(&drafts),
            [
                (1, "at start-up".to_owned(), true),
                (2, "the same cache".to_owned(), false)
            ]
        );
        let field = field(&drafts, agent()).unwrap();
        assert_eq!((field.number, field.edits), (1, false));
        assert_eq!(commented_item(&drafts, agent()), Some(ItemId::new(3)));
        save(&mut drafts);
        let rows = rows(&drafts, agent());
        let listed: Vec<(usize, &str)> = rows
            .iter()
            .map(|row| (row.number, row.passage.as_str()))
            .collect();
        assert_eq!(listed, [(1, "at start-up"), (2, "the same cache")]);
    }

    #[test]
    fn a_comment_being_written_is_kept_when_the_field_opens_on_another_passage() {
        let mut drafts = Drafts::default();
        add(&mut drafts, 3, "at start-up", "Compute it.");
        let first = rows(&drafts, agent())[0].id;

        reply(&mut drafts, agent(), passage(9, "the same cache"));
        quotes::type_comment(&mut drafts, "In its own".to_owned());
        edit(&mut drafts, agent(), first);

        let comments: Vec<String> = rows(&drafts, agent())
            .into_iter()
            .map(|row| row.comment)
            .collect();
        assert_eq!(comments, ["Compute it.", "In its own"]);
        assert_eq!(field(&drafts, agent()).unwrap().text, "Compute it.");
    }

    #[test]
    fn a_passage_left_without_a_comment_makes_no_quote() {
        let mut drafts = Drafts::default();

        reply(&mut drafts, agent(), passage(3, "at start-up"));
        reply(&mut drafts, agent(), passage(9, "the same cache"));

        assert_eq!(rows(&drafts, agent()), []);
        assert_eq!(numbers(&drafts), [(1, "the same cache".to_owned(), true)]);
    }

    #[test]
    fn back_keeps_a_typed_comment_and_an_emptied_one() {
        let mut drafts = Drafts::default();
        reply(&mut drafts, agent(), passage(3, "at start-up"));
        quotes::type_comment(&mut drafts, "Compute it.".to_owned());

        leave(&mut drafts, agent());

        let row = rows(&drafts, agent()).remove(0);
        assert_eq!(row.comment, "Compute it.");
        assert_eq!(field(&drafts, agent()), None);
        edit(&mut drafts, agent(), row.id);
        quotes::type_comment(&mut drafts, String::new());
        leave(&mut drafts, agent());
        assert_eq!(rows(&drafts, agent())[0].comment, "");
        reply(&mut drafts, agent(), passage(9, "the same cache"));
        leave(&mut drafts, agent());
        assert_eq!(rows(&drafts, agent()).len(), 1);
    }

    #[test]
    fn a_passages_number_keeps_its_name_once_it_is_a_quote() {
        let mut drafts = Drafts::default();
        reply(&mut drafts, agent(), passage(3, "at start-up"));
        let before = marks(&drafts, agent())[0].key.clone();
        quotes::type_comment(&mut drafts, "Compute it.".to_owned());
        save(&mut drafts);
        let after = marks(&drafts, agent())[0].key.clone();

        add(&mut drafts, 3, "at start-up", "Both of them.");

        assert_eq!(before, after);
        let keys: BTreeSet<String> = marks(&drafts, agent())
            .into_iter()
            .map(|mark| mark.key)
            .collect();
        assert_eq!(keys.len(), 2, "two quotes of one passage have two names");
    }

    #[test]
    fn a_tap_on_the_quote_being_edited_keeps_what_is_typed() {
        let mut drafts = Drafts::default();
        add(&mut drafts, 3, "at start-up", "Compute it.");
        let id = rows(&drafts, agent())[0].id;
        edit(&mut drafts, agent(), id);
        quotes::type_comment(&mut drafts, "Compute it per timestamp.".to_owned());

        edit(&mut drafts, agent(), id);

        let field = field(&drafts, agent()).unwrap();
        assert_eq!(field.text, "Compute it per timestamp.");
    }

    #[test]
    fn another_agents_field_does_not_show() {
        let mut drafts = Drafts::default();

        reply(&mut drafts, agent(), passage(3, "at start-up"));

        let other = AgentId::new(2);
        assert_eq!(field(&drafts, other), None);
        assert_eq!(marks(&drafts, other), []);
        assert_eq!(commented_item(&drafts, other), None);
    }
}
