/// The text of a recording so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveText {
    /// The text that no longer changes.
    pub said: String,
    /// The words after it, which may still change.
    pub hearing: String,
}
