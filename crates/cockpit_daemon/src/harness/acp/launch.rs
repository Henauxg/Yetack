use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use cockpit_protocol::{AcpProgram, ClaudeCommandLine, CredentialSource, Profile};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::harness::acp::{Opening, Wire as AcpWire};
use crate::harness::{Wire, codex};
use crate::process::program::{self, HarnessProgram, NESTED_SESSION_ENV, WORKING_FOLDER_ENV};
use crate::process::{self, ProcessError, ProcessEvent, Spawned};
use crate::profiles::{API_KEY_ENV, AUTH_TOKEN_ENV, FromEnvironment, OAUTH_TOKEN_ENV};
use crate::store::{self, RawLog, StoreError};

/// The keys and tokens a model provider bills, beside those Codex reads. Programs prefer them to a
/// login of their own. The tokens of GitHub stay: the agent's `git` and `gh` use them.
const CREDENTIALS_ENV: [&str; 11] = [
    API_KEY_ENV,
    AUTH_TOKEN_ENV,
    OAUTH_TOKEN_ENV,
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_GENERATIVE_AI_API_KEY",
    "MISTRAL_API_KEY",
    "DASHSCOPE_API_KEY",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
    "XAI_API_KEY",
];

/// What a program gets from its profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AcpEnv {
    pub(crate) folder: PathBuf,
    /// The variables that hold `folder`.
    pub(crate) folder_variables: Vec<String>,
    pub(crate) credentials: FromEnvironment,
}

impl AcpEnv {
    pub(crate) fn new(
        folder: PathBuf,
        program: &AcpProgram,
        credentials: CredentialSource,
    ) -> Self {
        let names = program.folder_variables.iter();
        Self {
            folder,
            folder_variables: names.map(|name| name.as_str().to_owned()).collect(),
            credentials: credentials.into(),
        }
    }
}

/// How to start the program of one agent, and the session it opens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AcpCommand {
    pub(crate) command: ClaudeCommandLine,
    pub(crate) env: AcpEnv,
    pub(crate) folder: PathBuf,
    pub(crate) opening: Opening,
}

impl AcpCommand {
    /// The program, and the command that runs it. Makes the profile's folder when its program uses
    /// it. It blocks.
    pub(super) fn prepare(&self) -> (HarnessProgram, io::Result<Command>) {
        if !self.env.folder_variables.is_empty()
            && let Err(error) = create(&self.env.folder)
        {
            // The program then says which folder is missing, or makes it.
            tracing::warn!(%error, "cannot make the profile's folder");
        }
        let program = program::resolve_named(&self.command);
        let command = self.command_of(&program);
        (program, command)
    }

    /// On Unix, the program leads a process group of its own, so that killing the group also ends
    /// its MCP servers and the commands it started.
    fn command_of(&self, program: &HarnessProgram) -> io::Result<Command> {
        let mut command = program::resolved_command(program, &[])?;
        command
            .current_dir(&self.folder)
            .env(WORKING_FOLDER_ENV, &self.folder)
            .env_remove(NESTED_SESSION_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if self.env.credentials == FromEnvironment::Remove {
            for name in CREDENTIALS_ENV.into_iter().chain(codex::CREDENTIALS_ENV) {
                command.env_remove(name);
            }
        }
        for name in &self.env.folder_variables {
            command.env(name, &self.env.folder);
        }
        #[cfg(unix)]
        command.process_group(0);
        Ok(command)
    }
}

/// Makes the profile's folder when its program uses it. It blocks.
pub(crate) fn make_folder(profile: &Profile) -> Result<(), StoreError> {
    let used = profile
        .program
        .as_ref()
        .is_some_and(|program| !program.folder_variables.is_empty());
    if used {
        create(&profile.folder)
    } else {
        Ok(())
    }
}

fn create(folder: &Path) -> Result<(), StoreError> {
    if folder.is_dir() {
        return Ok(());
    }
    store::create_private_folder(folder)
}

/// Starts the program, and makes the task that owns it. Each event goes to `events` through `wrap`.
/// It waits until the program runs in its folder, so a folder on a stuck mount holds it.
pub(crate) fn spawn<T, M, W>(
    command: &AcpCommand,
    raw_log: Option<RawLog>,
    events: mpsc::Sender<M>,
    wrap: W,
) -> Result<Spawned<T>, ProcessError>
where
    T: Send + 'static,
    M: Send + 'static,
    W: Fn(ProcessEvent<T>) -> M + Send + 'static,
{
    let (program, child) = command.prepare();
    let child = child.map_err(|source| ProcessError::Spawn {
        program: program.path.clone(),
        source,
    })?;
    #[cfg(windows)]
    let launch = program.launch();
    process::start(
        child,
        &program.path,
        Wire::Acp(Box::new(AcpWire::new(command.opening.clone()))),
        raw_log,
        events,
        wrap,
        #[cfg(windows)]
        launch,
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    fn variables(credentials: CredentialSource) -> Vec<(String, Option<String>)> {
        let program: AcpProgram = serde_json::from_str(
            r#"{"command":"example acp","folder_variables":["EXAMPLE_HOME","XDG_DATA_HOME"]}"#,
        )
        .unwrap();
        let folder = PathBuf::from("/home/sam/.acp-work");
        let command = AcpCommand {
            env: AcpEnv::new(folder, &program, credentials),
            command: program.command,
            folder: PathBuf::from("/srv/shop"),
            opening: Opening::default(),
        };
        let resolved = program::resolve_named(&command.command);
        let text = |value: &OsStr| value.to_string_lossy().into_owned();
        command
            .command_of(&resolved)
            .unwrap()
            .as_std()
            .get_envs()
            .map(|(name, value)| (text(name), value.map(text)))
            .collect()
    }

    /// A key in the daemon's environment must not be billed for a profile that signs in.
    #[test]
    fn a_profile_that_signs_in_gets_its_folder_and_no_key() {
        let signed_in = variables(CredentialSource::SignIn);
        let with_key = variables(CredentialSource::Environment);

        for name in ["EXAMPLE_HOME", "XDG_DATA_HOME"] {
            let folder = (name.to_owned(), Some("/home/sam/.acp-work".to_owned()));
            assert!(signed_in.contains(&folder), "{name}");
            assert!(with_key.contains(&folder), "{name}");
        }
        for name in CREDENTIALS_ENV.into_iter().chain(codex::CREDENTIALS_ENV) {
            assert!(signed_in.contains(&(name.to_owned(), None)), "{name}");
            assert!(!with_key.iter().any(|(set, _)| set == name), "{name}");
        }
    }
}
