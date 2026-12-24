use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use crate::parse_error::ParseError;
use crate::wire;

/// The answer to `skills/list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkillList {
    /// One per folder asked about.
    #[serde(rename = "data")]
    pub folders: Vec<FolderSkills>,
}

/// The skills an agent in one folder has: the folder's own, and those of the user and of Codex.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FolderSkills {
    pub skills: Vec<Skill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The file that holds it. A prompt names it to have Codex load the skill.
    pub path: PathBuf,
    /// The user can turn a skill off in Codex's settings.
    pub enabled: bool,
}

impl TryFrom<Value> for SkillList {
    type Error = ParseError;

    fn try_from(answer: Value) -> Result<Self, ParseError> {
        wire::read_answer(answer, "skills/list")
    }
}
