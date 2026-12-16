//! A list that a search field filters, with the row the keys and the pointer highlight: the new
//! agent page's past sessions, and the agents a scheduled task can send its runs to.

use super::actions::{Direction, moved};

/// What the search field holds, and the row it highlights.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListSearch {
    pub query: String,
    /// An index into the rows the query leaves.
    pub highlighted: usize,
}

impl ListSearch {
    /// The query changed: the highlight goes back to the first row.
    pub fn type_query(&mut self, query: String) {
        self.query = query;
        self.highlighted = 0;
    }

    /// The field holds something other than blanks.
    pub fn is_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Up or Down, among `count` rows. The highlight stops at either end.
    pub fn step(&mut self, count: usize, direction: Direction) {
        self.highlighted = moved(self.highlighted, count, direction);
    }

    /// The pointer moved onto row `index` of `count`: it takes the highlight. A row of a list
    /// the query has since narrowed changes nothing. Returns whether the highlight moved.
    pub fn point(&mut self, index: usize, count: usize) -> bool {
        if index >= count || index == self.highlighted {
            return false;
        }
        self.highlighted = index;
        true
    }

    /// The row Enter picks among `count`: the highlighted one, while it is listed.
    pub fn picked(&self, count: usize) -> Option<usize> {
        (self.highlighted < count).then_some(self.highlighted)
    }
}

/// Whether one of `fields` holds `query`, whatever its case. A blank query matches every row.
pub fn matches(query: &str, fields: &[&str]) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    fields
        .iter()
        .any(|field| field.to_lowercase().contains(&query))
}

/// A piece of a row's text, which the search marks when it matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub matched: bool,
}

/// `text` cut where `query` matches it, whatever the case, each match marked. A blank query marks
/// nothing.
pub fn marked(text: &str, query: &str) -> Vec<Piece> {
    let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut push = |text: &str, matched: bool| match pieces.last_mut() {
        Some(last) if last.matched == matched => last.text.push_str(text),
        _ if text.is_empty() => {}
        _ => pieces.push(Piece {
            text: text.to_owned(),
            matched,
        }),
    };
    if query.iter().all(|character| character.is_whitespace()) {
        push(text, false);
        return pieces;
    }
    let mut rest = text;
    while !rest.is_empty() {
        match match_len(rest, &query) {
            Some(len) => {
                let (matched, after) = rest.split_at(len);
                push(matched, true);
                rest = after;
            }
            None => {
                let next = rest.chars().next().map_or(rest.len(), char::len_utf8);
                let (plain, after) = rest.split_at(next);
                push(plain, false);
                rest = after;
            }
        }
    }
    pieces
}

/// The length in bytes of the start of `text` that matches the lower case `query`.
fn match_len(text: &str, query: &[char]) -> Option<usize> {
    let mut wanted = query.iter();
    let mut len = 0;
    for character in text.chars() {
        let lower: Vec<char> = character.to_lowercase().collect();
        for lower_character in &lower {
            if wanted.next() != Some(lower_character) {
                return None;
            }
        }
        len += character.len_utf8();
        if wanted.len() == 0 {
            return Some(len);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_puts_the_highlight_back_on_the_first_row() {
        let mut search = ListSearch {
            query: "sh".to_owned(),
            highlighted: 3,
        };

        search.type_query("shop".to_owned());

        assert_eq!(search.highlighted, 0);
        assert!(search.is_searching());
        search.type_query("  ".to_owned());
        assert!(!search.is_searching(), "blanks search nothing");
    }

    #[test]
    fn the_keys_stop_at_either_end() {
        let mut search = ListSearch::default();

        search.step(3, Direction::Up);
        let top = search.highlighted;
        search.step(3, Direction::Down);
        search.step(3, Direction::Down);
        search.step(3, Direction::Down);

        assert_eq!(top, 0);
        assert_eq!(search.highlighted, 2);
    }

    #[test]
    fn the_pointer_takes_the_highlight_on_a_row_that_is_still_listed() {
        let mut search = ListSearch::default();

        let moved = search.point(1, 3);
        let same = search.point(1, 3);
        let gone = search.point(5, 3);

        assert!(moved);
        assert!(!same, "the same row renders nothing");
        assert!(!gone);
        assert_eq!(search.highlighted, 1);
    }

    #[test]
    fn enter_picks_the_highlighted_row_while_it_is_listed() {
        let search = ListSearch {
            query: String::new(),
            highlighted: 4,
        };

        assert_eq!(search.picked(6), Some(4));
        assert_eq!(search.picked(2), None);
        assert_eq!(search.picked(0), None);
    }

    #[test]
    fn a_query_matches_any_field_whatever_its_case() {
        assert!(matches("SHOP", &["Fix the cart", "/work/shop"]));
        assert!(matches("", &["anything"]));
        assert!(
            matches("  ", &["Deps", "/srv/tools"]),
            "a blank query is no search, as `is_searching` says"
        );
        assert!(!matches("blog", &["Fix the cart", "/work/shop"]));
    }

    fn pieces(text: &str, query: &str) -> Vec<(String, bool)> {
        marked(text, query)
            .into_iter()
            .map(|piece| (piece.text, piece.matched))
            .collect()
    }

    #[test]
    fn each_match_is_marked_whatever_its_case() {
        assert_eq!(
            pieces("~/services/invoices", "INV"),
            [
                ("~/services/".to_owned(), false),
                ("inv".to_owned(), true),
                ("oices".to_owned(), false)
            ]
        );
        assert_eq!(
            pieces("Migrate the invoices: inv", "inv"),
            [
                ("Migrate the ".to_owned(), false),
                ("inv".to_owned(), true),
                ("oices: ".to_owned(), false),
                ("inv".to_owned(), true)
            ]
        );
    }

    #[test]
    fn a_blank_query_or_no_match_marks_nothing() {
        assert_eq!(pieces("Élan", " "), [("Élan".to_owned(), false)]);
        assert_eq!(pieces("Élan", "élan"), [("Élan".to_owned(), true)]);
        assert_eq!(
            pieces("Fix the cart", "blog"),
            [("Fix the cart".to_owned(), false)]
        );
        assert!(pieces("", "x").is_empty());
    }
}
