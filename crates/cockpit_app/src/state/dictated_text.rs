//! Where dictated words go in the text of a field.

use super::Utf16Offset;

/// Adds `words` at the end of `text`, a space apart from a word.
pub fn append(text: &mut String, words: &str) {
    if !text.is_empty() && !text.ends_with(char::is_whitespace) {
        text.push(' ');
    }
    text.push_str(words);
}

/// What stands between words and the `after` that follows them: a space before a word, and nothing
/// before a punctuation mark.
pub fn gap_before(after: &str) -> &'static str {
    if after.starts_with(char::is_alphanumeric) {
        " "
    } else {
        ""
    }
}

/// `words` between two parts of a text, a space apart from a word on each side, and the place
/// after them.
pub fn between(before: &str, words: &str, after: &str) -> (String, Utf16Offset) {
    let mut text = before.to_owned();
    if words.is_empty() {
        let caret = Utf16Offset::end_of(&text);
        text.push_str(after);
        return (text, caret);
    }
    append(&mut text, words);
    let caret = Utf16Offset::end_of(&text);
    text.push_str(gap_before(after));
    text.push_str(after);
    (text, caret)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn appended(text: &str) -> String {
        let mut text = text.to_owned();
        append(&mut text, "run it");
        text
    }

    #[test]
    fn words_at_the_end_are_a_space_apart_from_a_word() {
        assert_eq!(appended(""), "run it");
        assert_eq!(appended("Now"), "Now run it");
        assert_eq!(appended("Now "), "Now run it");
        assert_eq!(appended("Now:\n"), "Now:\nrun it");
    }

    #[test]
    fn words_at_the_caret_are_a_space_apart_on_each_side() {
        let place = |before, after| {
            let (text, caret) = between(before, "run it", after);
            (text, caret.get())
        };

        assert_eq!(place("Now", "twice"), ("Now run it twice".to_owned(), 10));
        assert_eq!(place("Now ", " twice"), ("Now run it twice".to_owned(), 10));
        assert_eq!(place("Now", "."), ("Now run it.".to_owned(), 10));
        assert_eq!(place("", ""), ("run it".to_owned(), 6));
        assert_eq!(place("🙂", ""), ("🙂 run it".to_owned(), 9));
    }

    #[test]
    fn no_words_leave_the_text_as_it_is() {
        let (text, caret) = between("Now", "", "twice");

        assert_eq!((text.as_str(), caret.get()), ("Nowtwice", 3));
    }
}
