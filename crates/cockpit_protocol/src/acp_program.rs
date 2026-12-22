//! The program of an ACP profile: any coding agent that speaks the Agent Client Protocol.

use serde::{Deserialize, Serialize};

use crate::claude_command::ClaudeCommandLine;

/// The most variables a program gets the profile's folder in.
pub const MAX_FOLDER_VARIABLES: usize = 8;
const MAX_VARIABLE_CHARS: usize = 100;

/// How the daemon runs the agents of an ACP profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpProgram {
    /// The whole command, such as `opencode acp`. The daemon adds no argument, and runs it with no
    /// shell, as the Claude command.
    pub command: ClaudeCommandLine,
    /// The variables that give the program the profile's folder, such as `QWEN_HOME`. Without
    /// one, the program uses a folder of its own, whatever the profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folder_variables: Vec<FolderVariable>,
}

/// The name of an environment variable: ASCII letters, digits and `_`, with no digit first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FolderVariable(String);

/// Why a text is no variable's name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is no name of an environment variable")]
pub struct NotAVariable(String);

impl FolderVariable {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for FolderVariable {
    type Error = NotAVariable;

    fn try_from(name: String) -> Result<Self, NotAVariable> {
        let plain = |character: char| character.is_ascii_alphanumeric() || character == '_';
        let starts_well = !name.starts_with(|first: char| first.is_ascii_digit());
        if name.is_empty()
            || name.len() > MAX_VARIABLE_CHARS
            || !starts_well
            || !name.chars().all(plain)
        {
            return Err(NotAVariable(name));
        }
        Ok(Self(name))
    }
}

impl From<FolderVariable> for String {
    fn from(variable: FolderVariable) -> Self {
        variable.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_name_is_a_variable() {
        let long = "A".repeat(MAX_VARIABLE_CHARS + 1);
        for name in ["", "1HOME", "QWEN HOME", "A=B", "PATH;", "ÉTAT", &long] {
            assert!(FolderVariable::try_from(name.to_owned()).is_err(), "{name}");
        }
        for name in ["QWEN_HOME", "_x1"] {
            assert!(FolderVariable::try_from(name.to_owned()).is_ok(), "{name}");
        }
    }

    #[test]
    fn a_program_travels_as_its_texts() {
        let text = r#"{"command":"qwen --acp","folder_variables":["QWEN_HOME"]}"#;
        let program: AcpProgram = serde_json::from_str(text).unwrap();
        let plain: AcpProgram = serde_json::from_str(r#"{"command":"agy acp"}"#).unwrap();

        assert_eq!(program.command.words(), ["qwen", "--acp"]);
        assert_eq!(serde_json::to_string(&program).unwrap(), text);
        assert!(plain.folder_variables.is_empty());
        assert!(serde_json::from_str::<AcpProgram>(r#"{"command":""}"#).is_err());
        assert!(
            serde_json::from_str::<AcpProgram>(r#"{"command":"a","folder_variables":["LD=x"]}"#)
                .is_err()
        );
    }
}
