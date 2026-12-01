//! The Claude command: how a daemon runs `claude`, when the program alone is not enough.

use serde::{Deserialize, Serialize};

/// The longest Claude command a daemon keeps: every welcome carries it.
pub const MAX_CLAUDE_COMMAND_CHARS: usize = 4096;

/// A command line split into words with a POSIX shell's quotes and backslashes, which runs with
/// no shell. The first word is the program, and the others go before the arguments the daemon
/// gives `claude`.
///
/// For example, `direnv exec . claude` runs `direnv` with `exec . claude --output-format …`, in
/// the agent's folder. No variable, `~` or glob is expanded, and a `#` that starts a word starts
/// a comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ClaudeCommandLine {
    /// As the user wrote it, trimmed.
    text: String,
    /// At least one.
    words: Vec<String>,
}

/// Why a text is no Claude command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClaudeCommandError {
    #[error("the Claude command has a quote that is not closed")]
    Unclosed,
    #[error("the Claude command names no program")]
    Empty,
    #[error("the Claude command holds a NUL character")]
    Nul,
    #[error("the Claude command is over {MAX_CLAUDE_COMMAND_CHARS} characters")]
    TooLong,
}

impl ClaudeCommandLine {
    /// The command `text` names, or `None` for a text of blanks or comments alone: the daemon
    /// then runs `claude` as it would without a command.
    pub fn parse(text: &str) -> Result<Option<Self>, ClaudeCommandError> {
        let text = text.trim();
        if text.chars().count() > MAX_CLAUDE_COMMAND_CHARS {
            return Err(ClaudeCommandError::TooLong);
        }
        if text.contains('\0') {
            return Err(ClaudeCommandError::Nul);
        }
        let words = shell_words::split(text).map_err(|_| ClaudeCommandError::Unclosed)?;
        // `''` is a word, but names no program.
        if words.first().is_none_or(String::is_empty) {
            return if words.is_empty() {
                Ok(None)
            } else {
                Err(ClaudeCommandError::Empty)
            };
        }
        Ok(Some(Self {
            text: text.to_owned(),
            words,
        }))
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Every word, the program first.
    #[must_use]
    pub fn words(&self) -> &[String] {
        &self.words
    }

    /// The first word.
    #[must_use]
    pub fn program(&self) -> &str {
        self.words.first().map_or("", String::as_str)
    }

    /// The words after the program, which go before `claude`'s own arguments.
    #[must_use]
    pub fn leading_args(&self) -> &[String] {
        self.words.get(1..).unwrap_or_default()
    }
}

impl TryFrom<String> for ClaudeCommandLine {
    type Error = ClaudeCommandError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)?.ok_or(ClaudeCommandError::Empty)
    }
}

impl From<ClaudeCommandLine> for String {
    fn from(command: ClaudeCommandLine) -> Self {
        command.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        ClaudeCommandLine::parse(text)
            .unwrap()
            .unwrap()
            .words()
            .to_vec()
    }

    #[test]
    fn the_first_word_is_the_program_and_the_others_lead_claudes_arguments() {
        let command = ClaudeCommandLine::parse("  direnv exec . claude ")
            .unwrap()
            .unwrap();

        assert_eq!(command.text(), "direnv exec . claude");
        assert_eq!(command.program(), "direnv");
        assert_eq!(command.leading_args(), ["exec", ".", "claude"]);
    }

    #[test]
    fn quotes_and_backslashes_join_a_word_as_a_shell_would() {
        assert_eq!(
            words(r#""/opt/my tools/wrap" --env 'A B' plain\ space "say \"hi\"" claude"#),
            [
                "/opt/my tools/wrap",
                "--env",
                "A B",
                "plain space",
                r#"say "hi""#,
                "claude"
            ]
        );
    }

    #[test]
    fn nothing_is_expanded() {
        assert_eq!(
            words("wrap $HOME ~ *.json"),
            ["wrap", "$HOME", "~", "*.json"]
        );
    }

    #[test]
    fn blanks_name_no_command() {
        assert_eq!(ClaudeCommandLine::parse(""), Ok(None));
        assert_eq!(ClaudeCommandLine::parse(" \t\n"), Ok(None));
        assert_eq!(ClaudeCommandLine::parse("# claude"), Ok(None));
    }

    #[test]
    fn a_text_that_does_not_split_is_refused() {
        assert_eq!(
            ClaudeCommandLine::parse("direnv exec '. claude"),
            Err(ClaudeCommandError::Unclosed)
        );
        assert_eq!(
            ClaudeCommandLine::parse(r#"wrap "claude"#),
            Err(ClaudeCommandError::Unclosed)
        );
        assert_eq!(
            ClaudeCommandLine::parse("'' claude"),
            Err(ClaudeCommandError::Empty)
        );
        assert_eq!(
            ClaudeCommandLine::parse("wrap\0 claude"),
            Err(ClaudeCommandError::Nul)
        );
        let long = "a".repeat(MAX_CLAUDE_COMMAND_CHARS + 1);
        assert_eq!(
            ClaudeCommandLine::parse(&long),
            Err(ClaudeCommandError::TooLong)
        );
    }

    #[test]
    fn it_travels_as_its_text_and_a_bad_text_does_not_read() {
        let command = ClaudeCommandLine::parse("direnv exec . claude")
            .unwrap()
            .unwrap();

        let json = serde_json::to_string(&command).unwrap();

        assert_eq!(json, r#""direnv exec . claude""#);
        assert_eq!(
            serde_json::from_str::<ClaudeCommandLine>(&json).unwrap(),
            command
        );
        assert!(serde_json::from_str::<ClaudeCommandLine>(r#""wrap 'claude""#).is_err());
        assert!(serde_json::from_str::<ClaudeCommandLine>(r#""  ""#).is_err());
    }
}
