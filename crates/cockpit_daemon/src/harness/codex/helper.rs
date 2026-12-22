//! A `codex app-server` that opens no thread, for a question about a profile or for a sign-in.

use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use cockpit_protocol::{HarnessModel, HarnessModels};
use codex_protocol::{
    Account, AccountAnswer, ClientMessage, ClientRequest, Config, ConfigAnswer, DeviceCodeLogin,
    LoginCompleted, LoginStart, Model, ModelList, ModelListParams, Notification, RateLimits,
    RateLimitsAnswer, RequestId, ServerMessage,
};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time;

use crate::harness::codex::launch::CodexServer;
use crate::harness::codex::wire;
use crate::harness::codex::words::effort_from_word;
use crate::process::line_reader::{LineReader, ReadLine};
use crate::profiles::AuthStatus;

const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// How long Codex has to start and answer a question. It answers within a second, and a question
/// about the plan goes to OpenAI.
const ANSWER_TIME: Duration = Duration::from_secs(15);
/// Codex lists a handful of models, on one page.
const MAX_MODEL_PAGES: usize = 10;
/// How long Codex has to exit once its stdin closed, before it is killed.
const EXIT_TIME: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
pub(crate) enum HelperError {
    #[error("cannot run codex: {0}")]
    NotRun(#[from] io::Error),
    #[error("codex exited before it answered")]
    Exited,
    #[error("codex did not answer in time")]
    TimedOut,
    #[error("nobody typed the code in time")]
    CodeUnused,
    #[error("{0}")]
    Refused(String),
}

/// Dropping it kills Codex and what it started.
struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: LineReader<BufReader<ChildStdout>>,
    requests: i64,
    /// Ends every process of Codex once it drops.
    #[cfg(windows)]
    _job: Option<crate::process::job::Job>,
}

impl Helper {
    /// Starts Codex in `folder`, and shakes hands with it.
    async fn start(server: &CodexServer, folder: Option<&Path>) -> Result<Self, HelperError> {
        let server = server.clone();
        let folder = folder.map(Path::to_path_buf);
        let mut command =
            tokio::task::spawn_blocking(move || server.command(folder.as_deref(), &[]))
                .await
                .map_err(io::Error::other)??;
        command.stderr(Stdio::null());
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

            // `contain` resumes the process.
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let job = crate::process::contain(&mut child)?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(HelperError::Exited);
        };
        let mut helper = Self {
            child,
            stdin: Some(stdin),
            lines: LineReader::new(BufReader::new(stdout), MAX_LINE_BYTES),
            requests: 0,
            #[cfg(windows)]
            _job: job,
        };
        helper.ask::<Value>(wire::initialize()).await?;
        helper.write(&ClientMessage::initialized()).await?;
        Ok(helper)
    }

    async fn write(&mut self, message: &ClientMessage) -> Result<(), HelperError> {
        let line = message.to_line().map_err(io::Error::other)?;
        let stdin = self.stdin.as_mut().ok_or(HelperError::Exited)?;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    async fn ask<T>(&mut self, request: ClientRequest) -> Result<T, HelperError>
    where
        T: TryFrom<Value, Error: ToString>,
    {
        self.requests = self.requests.saturating_add(1);
        let id = RequestId::Number(self.requests);
        self.write(&ClientMessage::request(id.clone(), request))
            .await?;
        loop {
            if let ServerMessage::Answer(answer) = self.message().await?
                && answer.id == id
            {
                let body = answer
                    .result
                    .map_err(|error| HelperError::Refused(error.message))?;
                return T::try_from(body).map_err(|error| HelperError::Refused(error.to_string()));
            }
        }
    }

    /// The next message the daemon can read.
    async fn message(&mut self) -> Result<ServerMessage, HelperError> {
        loop {
            match self.lines.next().await? {
                Some(ReadLine::Line(line)) => match line.parse() {
                    Ok(message) => return Ok(message),
                    Err(error) => tracing::debug!(%error, "skipped a line from codex"),
                },
                Some(ReadLine::TooLong { bytes }) => {
                    tracing::debug!(bytes, "skipped a long line from codex");
                }
                None => return Err(HelperError::Exited),
            }
        }
    }

    /// Closes Codex's stdin and lets it exit, then kills what is left.
    async fn end(mut self) {
        self.stdin = None;
        if time::timeout(EXIT_TIME, self.child.wait()).await.is_err() {
            tracing::debug!("codex did not exit after its stdin closed: killing it");
        }
    }
}

#[cfg(unix)]
impl Drop for Helper {
    fn drop(&mut self) {
        // It does nothing once `end` waited for the exit.
        crate::process::kill_group(&mut self.child);
    }
}

/// The login Codex finds for a profile, asked in `folder`.
pub(crate) async fn login(
    server: &CodexServer,
    folder: Option<&Path>,
) -> Result<AuthStatus, HelperError> {
    let answer: AccountAnswer = one_answer(server, folder, ClientRequest::AccountRead {}).await?;
    Ok(match answer.account {
        Some(Account::Chatgpt(_)) => AuthStatus::Subscription,
        Some(Account::ApiKey | Account::Other) => AuthStatus::Key,
        None if answer.requires_openai_auth => AuthStatus::SignedOut,
        // A model server of the user's own, which bills no plan.
        None => AuthStatus::Key,
    })
}

/// The plan's limits, `None` for a login without a plan.
pub(crate) async fn plan_limits(
    server: &CodexServer,
    folder: Option<&Path>,
) -> Result<Option<RateLimits>, HelperError> {
    if login(server, folder).await? != AuthStatus::Subscription {
        return Ok(None);
    }
    let answer: RateLimitsAnswer =
        one_answer(server, folder, ClientRequest::RateLimitsRead).await?;
    Ok(Some(answer.rate_limits))
}

/// The models of the profile, with the defaults its settings and Codex give. Makes the profile's
/// folder when it is missing.
pub(crate) async fn models(
    server: &CodexServer,
    folder: Option<&Path>,
) -> Result<HarnessModels, HelperError> {
    in_time(async {
        let home = server.clone();
        tokio::task::spawn_blocking(move || home.make_home())
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        let mut helper = Helper::start(server, folder).await?;
        let read = read_models(&mut helper).await;
        helper.end().await;
        read
    })
    .await
}

async fn read_models(helper: &mut Helper) -> Result<HarnessModels, HelperError> {
    let ConfigAnswer { config } = helper.ask(ClientRequest::ConfigRead {}).await?;
    let mut models = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_MODEL_PAGES {
        let params = ModelListParams { cursor };
        let page: ModelList = helper.ask(ClientRequest::ModelList(params)).await?;
        models.extend(page.models);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    if cursor.is_some() {
        tracing::warn!("codex lists more models than the daemon reads");
    }
    Ok(harness_models(models, config))
}

fn harness_models(models: Vec<Model>, config: Config) -> HarnessModels {
    let listed_default = models.iter().find(|model| model.is_default);
    let default_model = config
        .model
        .or_else(|| listed_default.map(|model| model.model.clone()));
    let default_effort = config
        .model_reasoning_effort
        .and_then(|effort| effort_from_word(effort.as_str()));
    let shown = models.into_iter().filter(|model| !model.hidden);
    HarnessModels {
        models: shown.map(harness_model).collect(),
        default_model,
        default_effort,
    }
}

fn harness_model(model: Model) -> HarnessModel {
    let efforts = model.supported_reasoning_efforts.iter();
    HarnessModel {
        efforts: efforts
            .filter_map(|option| effort_from_word(option.reasoning_effort.as_str()))
            .collect(),
        default_effort: effort_from_word(model.default_reasoning_effort.as_str()),
        model: model.model,
        name: model.display_name,
    }
}

async fn one_answer<T>(
    server: &CodexServer,
    folder: Option<&Path>,
    request: ClientRequest,
) -> Result<T, HelperError>
where
    T: TryFrom<Value, Error: ToString>,
{
    in_time(async {
        let mut helper = Helper::start(server, folder).await?;
        let answer = helper.ask(request).await;
        helper.end().await;
        answer
    })
    .await
}

/// Gives `asked` up after [`ANSWER_TIME`].
async fn in_time<T>(asked: impl Future<Output = Result<T, HelperError>>) -> Result<T, HelperError> {
    time::timeout(ANSWER_TIME, asked)
        .await
        .unwrap_or(Err(HelperError::TimedOut))
}

/// A sign-in that waits for the user, who types its code in a browser.
pub(crate) struct WaitingLogin {
    pub(crate) login: DeviceCodeLogin,
    helper: Helper,
}

impl WaitingLogin {
    /// Asks Codex for a code. The profile's folder must exist.
    pub(crate) async fn start(
        server: &CodexServer,
        folder: Option<&Path>,
    ) -> Result<Self, HelperError> {
        in_time(async {
            let mut helper = Helper::start(server, folder).await?;
            let start = ClientRequest::LoginStart(LoginStart::ChatgptDeviceCode);
            let login = helper.ask(start).await?;
            Ok(Self { login, helper })
        })
        .await
    }

    /// Waits until the sign-in ends, with success or not. Codex gives the code a time limit.
    pub(crate) async fn ended(mut self) -> Result<(), HelperError> {
        loop {
            let message = self.helper.message().await?;
            let ServerMessage::Notification(Notification::LoginCompleted(LoginCompleted {
                login_id,
                success,
                error,
            })) = message
            else {
                continue;
            };
            if login_id.is_some_and(|id| id != self.login.login_id) {
                continue;
            }
            self.helper.end().await;
            return if success {
                Ok(())
            } else {
                let why = error.unwrap_or_else(|| "the sign-in failed".to_owned());
                Err(HelperError::Refused(why))
            };
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use crate::harness::codex::CodexEnv;
    use crate::profiles::FromEnvironment;
    use crate::test_script;

    use super::*;

    /// The clock is paused: it moves on once nothing but a timer is left to wait for.
    #[tokio::test(start_paused = true)]
    async fn a_codex_that_never_answers_is_given_up() {
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("codex");
        test_script::write_script(&program, "#!/bin/sh\nwhile read -r line; do :; done\n");
        let server = CodexServer {
            program,
            env: CodexEnv {
                home: temp.path().to_owned(),
                credentials: FromEnvironment::Remove,
            },
        };

        let models = models(&server, None).await;

        assert!(matches!(models, Err(HelperError::TimedOut)), "{models:?}");
    }
}
