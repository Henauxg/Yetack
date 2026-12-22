//! The effort levels, as Codex names them.

use cockpit_protocol::Effort;
use codex_protocol::ReasoningEffort;
use strum::VariantArray;

pub(crate) fn effort_word(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
        Effort::Ultra => "ultra",
        Effort::Persistent => "persistent",
    }
}

/// `None` for a word the cockpit has no level for.
pub(crate) fn effort_from_word(word: &str) -> Option<Effort> {
    Effort::VARIANTS
        .iter()
        .copied()
        .find(|&effort| effort_word(effort) == word)
}

pub(crate) fn reasoning_effort(effort: Effort) -> ReasoningEffort {
    ReasoningEffort::new(effort_word(effort).to_owned())
}
