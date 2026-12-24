use acp_protocol::{Content, Patch};

use crate::transcript::tools::{MAX_OUTPUT_BYTES, truncate};

/// A text the agent tells piece by piece, kept only as far as the transcript shows it.
#[derive(Debug, Default)]
pub(super) struct ToldText(String);

impl ToldText {
    pub(super) fn add(&mut self, piece: Content) {
        if let Some(text) = piece.into_text()
            && self.0.len() <= MAX_OUTPUT_BYTES
        {
            self.0.push_str(&text);
        }
    }

    /// A text told as a whole takes the place of the pieces told so far.
    pub(super) fn apply(&mut self, whole: Patch<Vec<Content>>) {
        match whole {
            Patch::Unchanged => {}
            Patch::Cleared => self.0.clear(),
            Patch::Set(pieces) => {
                self.0.clear();
                for piece in pieces {
                    self.add(piece);
                }
            }
        }
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    /// The text as the transcript shows it, `None` for a blank one.
    pub(super) fn shown(&self) -> Option<String> {
        let is_blank = self.0.trim().is_empty();
        (!is_blank).then(|| truncate(self.0.clone(), MAX_OUTPUT_BYTES))
    }
}
