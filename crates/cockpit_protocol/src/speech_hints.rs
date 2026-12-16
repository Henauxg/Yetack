//! `agent.speech_hints`: a project's names that dictation favors, from a file in the project.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::AgentId;

/// The folder that holds the hints file, in a folder of the project.
pub const SPEECH_HINTS_FOLDER: &str = ".yetack";
/// The hints file's name, in [`SPEECH_HINTS_FOLDER`].
pub const SPEECH_HINTS_FILE: &str = "speech-hints.txt";
/// The most bytes of the file the daemon reads. A longer file is cut there, then after its last
/// newline.
pub const MAX_SPEECH_HINTS_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechHintsParams {
    pub agent: AgentId,
}

/// The hints file nearest to the agent's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechHintsFile {
    /// Absolute.
    pub path: PathBuf,
    /// The text of the file's first [`MAX_SPEECH_HINTS_BYTES`] at most, read as UTF-16 after a
    /// UTF-16 byte order mark and as UTF-8 otherwise. What does not decode is replaced by
    /// `U+FFFD`, and the text can come out longer than the bytes. It comes from the project, so
    /// the app filters it.
    pub text: String,
}
