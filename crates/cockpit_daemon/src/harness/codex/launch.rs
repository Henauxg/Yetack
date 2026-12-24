use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;
use tokio::sync::mpsc;

use crate::harness::Wire;
use crate::harness::codex::Opening;
use crate::harness::codex::wire::Wire as CodexWire;
use crate::process::program::{self, HarnessProgram, NESTED_SESSION_ENV, WORKING_FOLDER_ENV};
use crate::process::{self, ProcessError, ProcessEvent, Spawned};
use crate::profiles::FromEnvironment;
use crate::store::{self, RawLog, StoreError};

const SERVER_ARG: &str = "app-server";
/// Codex's own setting for its folder, which holds its login, settings and sessions.
pub(crate) const CODEX_HOME_ENV: &str = "CODEX_HOME";
const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";
const CODEX_API_KEY_ENV: &str = "CODEX_API_KEY";
/// The keys and tokens Codex prefers to the folder's login.
pub(crate) const CREDENTIALS_ENV: [&str; 3] =
    [OPENAI_API_KEY_ENV, CODEX_API_KEY_ENV, "CODEX_ACCESS_TOKEN"];

/// What an agent's `codex` gets from its profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CodexEnv {
    pub(crate) home: PathBuf,
    pub(crate) credentials: FromEnvironment,
}

/// The `codex` of a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CodexServer {
    /// `codex`, or the path of another program.
    pub(crate) program: PathBuf,
    pub(crate) env: CodexEnv,
}

impl CodexServer {
    /// `codex app-server` with `settings`, in `folder`. Looks for the program: it blocks.
    ///
    /// On Unix, `codex` leads a process group of its own, so that killing the group also ends its
    /// MCP servers and the commands it started.
    pub(crate) fn command(
        &self,
        folder: Option<&Path>,
        settings: &[OsString],
    ) -> io::Result<Command> {
        self.command_of(&program::resolve_codex(&self.program), folder, settings)
    }

    fn command_of(
        &self,
        program: &HarnessProgram,
        folder: Option<&Path>,
        settings: &[OsString],
    ) -> io::Result<Command> {
        let mut args = vec![OsString::from(SERVER_ARG)];
        args.extend(settings.iter().cloned());
        let mut command = program::resolved_command(program, &args)?;
        if let Some(folder) = folder {
            command.current_dir(folder).env(WORKING_FOLDER_ENV, folder);
        }
        command
            .env_remove(NESTED_SESSION_ENV)
            .env(CODEX_HOME_ENV, &self.env.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if self.env.credentials == FromEnvironment::Remove {
            for name in CREDENTIALS_ENV {
                command.env_remove(name);
            }
        }
        #[cfg(unix)]
        command.process_group(0);
        Ok(command)
    }

    /// Makes the profile's folder when it is missing: Codex refuses to run without it. It blocks.
    pub(crate) fn make_home(&self) -> Result<(), StoreError> {
        if self.env.home.is_dir() {
            return Ok(());
        }
        store::create_private_folder(&self.env.home)
    }
}

/// How to start `codex` for one agent, and the thread it opens. No prompt goes on the command
/// line: other users can read it there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CodexCommand {
    pub(crate) server: CodexServer,
    pub(crate) folder: PathBuf,
    /// The arguments that give `codex` the daemon's MCP server, from `AgentTools::codex_args`.
    pub(crate) agent_tools: Vec<OsString>,
    pub(crate) opening: Opening,
}

/// Starts `codex`, and makes the task that owns it. Each event goes to `events` through `wrap`.
/// It waits until `codex` runs in its folder, so a folder on a stuck mount holds it.
pub(crate) fn spawn<T, M, W>(
    command: &CodexCommand,
    raw_log: Option<RawLog>,
    events: mpsc::Sender<M>,
    wrap: W,
) -> Result<Spawned<T>, ProcessError>
where
    T: Send + 'static,
    M: Send + 'static,
    W: Fn(ProcessEvent<T>) -> M + Send + 'static,
{
    if let Err(error) = command.server.make_home() {
        // Codex then says which folder is missing.
        tracing::warn!(%error, "cannot make the profile's folder");
    }
    let program = program::resolve_codex(&command.server.program);
    let child = command
        .server
        .command_of(&program, Some(&command.folder), &command.agent_tools)
        .map_err(|source| ProcessError::Spawn {
            program: program.path.clone(),
            source,
        })?;
    #[cfg(windows)]
    let launch = program.launch();
    process::start(
        child,
        &program.path,
        Wire::Codex(Box::new(CodexWire::new(command.opening.clone()))),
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
    use crate::process::program::TerminalName;

    fn variables(credentials: FromEnvironment) -> Vec<(String, Option<String>)> {
        let server = CodexServer {
            program: PathBuf::from("codex"),
            env: CodexEnv {
                home: PathBuf::from("/home/sam/.codex-work"),
                credentials,
            },
        };
        let program = HarnessProgram {
            path: PathBuf::from("codex"),
            name: TerminalName::Plain,
            leading: Vec::new(),
        };
        let text = |value: &OsStr| value.to_string_lossy().into_owned();
        server
            .command_of(&program, Some(Path::new("/srv/shop")), &[])
            .unwrap()
            .as_std()
            .get_envs()
            .map(|(name, value)| (text(name), value.map(text)))
            .collect()
    }

    /// A key in the daemon's environment must not be billed for a profile that signs in.
    #[test]
    fn a_profile_that_signs_in_gets_its_folder_and_no_key() {
        let signed_in = variables(FromEnvironment::Remove);
        let with_key = variables(FromEnvironment::Keep);

        let home = (
            "CODEX_HOME".to_owned(),
            Some("/home/sam/.codex-work".to_owned()),
        );
        assert!(signed_in.contains(&home));
        assert!(with_key.contains(&home));
        for name in CREDENTIALS_ENV {
            assert!(signed_in.contains(&(name.to_owned(), None)), "{name}");
            assert!(!with_key.iter().any(|(set, _)| set == name), "{name}");
        }
    }
}
