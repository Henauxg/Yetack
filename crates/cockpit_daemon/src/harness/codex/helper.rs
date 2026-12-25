//! A `codex app-server` that opens no thread, for a question about a profile or for a sign-in.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::time::Duration;

use cockpit_protocol::{HarnessModel, HarnessModels, PastSession, ProfileId, SessionId, Timestamp};
use codex_protocol::{
    Account, AccountAnswer, ClientMessage, ClientRequest, Config, ConfigAnswer, DeviceCodeLogin,
    ListedThread, LoginCompleted, LoginStart, Model, ModelList, ModelListParams, Notification,
    RateLimits, RateLimitsAnswer, RequestId, ServerMessage, ThreadList, ThreadListParams,
};
use serde_json::Value;
use tokio::time;

use crate::harness::codex::launch::CodexServer;
use crate::harness::codex::wire;
use crate::harness::codex::words::effort_from_word;
use crate::harness::helper_process::HelperProcess;
use crate::harness::kept_session::{self, KeptSession, MAX_LISTED};
use crate::process::START_TIMEOUT;
use crate::profiles::AuthStatus;

/// How long Codex has to start and answer a question. It answers within a second, and a question
/// about the plan goes to OpenAI.
const ANSWER_TIME: Duration = Duration::from_secs(15);
/// How long Codex has to list the threads it keeps, however many they are, once it has started
/// within [`START_TIMEOUT`].
const LIST_TIME: Duration = Duration::from_secs(90);
/// A page holds the first prompt of each thread, whole, and has to fit in a line.
const THREADS_PER_PAGE: u32 = 25;
const MAX_THREAD_PAGES: usize = 100;
/// Codex lists a handful of models, on one page.
const MAX_MODEL_PAGES: usize = 10;

#[derive(Debug, thiserror::Error)]
pub(crate) enum HelperError {
    #[error("cannot run codex: {0}")]
    NotRun(#[from] io::Error),
    #[error("codex exited before it answered")]
    Exited,
    #[error("codex did not start in time")]
    NotStarted,
    #[error("codex did not answer in time")]
    TimedOut,
    #[error("nobody typed the code in time")]
    CodeUnused,
    #[error("{0}")]
    Refused(String),
}

pub(super) struct Helper {
    process: HelperProcess,
    requests: i64,
}

impl Helper {
    /// Starts Codex in `folder`, and shakes hands with it.
    pub(super) async fn start(
        server: &CodexServer,
        folder: Option<&Path>,
    ) -> Result<Self, HelperError> {
        let server = server.clone();
        let folder = folder.map(Path::to_path_buf);
        let command = tokio::task::spawn_blocking(move || server.command(folder.as_deref(), &[]))
            .await
            .map_err(io::Error::other)??;
        let mut helper = Self {
            process: HelperProcess::start(command)?,
            requests: 0,
        };
        helper
            .ask::<Value>(ClientRequest::Initialize(wire::initialize()))
            .await?;
        helper.write(&ClientMessage::initialized()).await?;
        Ok(helper)
    }

    /// Starts Codex within `limit`. Makes the profile's folder when it is missing.
    pub(super) async fn start_within(
        limit: Duration,
        server: &CodexServer,
        folder: Option<&Path>,
    ) -> Result<Self, HelperError> {
        let starting = async {
            make_home(server).await?;
            Self::start(server, folder).await
        };
        time::timeout(limit, starting)
            .await
            .unwrap_or(Err(HelperError::NotStarted))
    }

    pub(super) async fn end(self) {
        self.process.end().await;
    }

    async fn write(&mut self, message: &ClientMessage) -> Result<(), HelperError> {
        let line = message.to_line().map_err(io::Error::other)?;
        self.process.write(&line).await?;
        Ok(())
    }

    pub(super) async fn ask<T>(&mut self, request: ClientRequest) -> Result<T, HelperError>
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
            let line = self.process.next_line().await?;
            match line.ok_or(HelperError::Exited)?.parse() {
                Ok(message) => return Ok(message),
                Err(error) => tracing::debug!(%error, "skipped a line from codex"),
            }
        }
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
    in_time(ANSWER_TIME, async {
        make_home(server).await?;
        let mut helper = Helper::start(server, folder).await?;
        let read = read_models(&mut helper).await;
        helper.end().await;
        read
    })
    .await
}

async fn make_home(server: &CodexServer) -> Result<(), HelperError> {
    let server = server.clone();
    tokio::task::spawn_blocking(move || server.make_home())
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
    Ok(())
}

/// The threads of the profile that a user started, newest first, whatever their folder. Makes the
/// profile's folder when it is missing.
pub(crate) async fn past_sessions(
    server: &CodexServer,
    folder: Option<&Path>,
    profile: ProfileId,
) -> Result<Vec<PastSession>, HelperError> {
    let mut helper = Helper::start_within(START_TIMEOUT, server, folder).await?;
    let threads = in_time(LIST_TIME, read_threads(&mut helper)).await;
    helper.end().await;
    let threads = threads?.into_iter().map(kept_session);
    Ok(kept_session::past_sessions(threads, profile))
}

async fn read_threads(helper: &mut Helper) -> Result<Vec<ListedThread>, HelperError> {
    let mut threads: Vec<ListedThread> = Vec::new();
    // A thread moves to another page as it changes.
    let mut known = HashSet::new();
    let mut cursor = None;
    for _ in 0..MAX_THREAD_PAGES {
        let params = ThreadListParams::new(cursor, THREADS_PER_PAGE);
        let page: ThreadList = helper.ask(ClientRequest::ThreadList(params)).await?;
        if page.unreadable > 0 {
            tracing::warn!(
                threads = page.unreadable,
                "codex lists threads that do not read"
            );
        }
        let page_threads = page.threads.into_iter();
        threads.extend(page_threads.filter(|thread| known.insert(thread.id.clone())));
        cursor = page.next_cursor;
        if cursor.is_none() || threads.len() >= MAX_LISTED {
            break;
        }
    }
    threads.truncate(MAX_LISTED);
    Ok(threads)
}

fn kept_session(thread: ListedThread) -> KeptSession {
    KeptSession {
        id: SessionId::new(thread.id.as_str().to_owned()),
        folder: thread.cwd,
        title: thread.name,
        first_prompt: Some(thread.preview),
        last_activity: thread.updated_at.and_then(Timestamp::from_system_time),
    }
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
    in_time(ANSWER_TIME, async {
        let mut helper = Helper::start(server, folder).await?;
        let answer = helper.ask(request).await;
        helper.end().await;
        answer
    })
    .await
}

/// Gives `asked` up after `limit`.
pub(super) async fn in_time<T>(
    limit: Duration,
    asked: impl Future<Output = Result<T, HelperError>>,
) -> Result<T, HelperError> {
    time::timeout(limit, asked)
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
        in_time(ANSWER_TIME, async {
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

    fn silent_codex(folder: &Path) -> CodexServer {
        codex_script(folder, "")
    }

    /// A Codex that runs `first`, then reads what it is sent and says nothing.
    fn codex_script(folder: &Path, first: &str) -> CodexServer {
        let program = folder.join("codex");
        let script = format!("#!/bin/sh\n{first}\nwhile read -r line; do :; done\n");
        test_script::write_script(&program, &script);
        CodexServer {
            program,
            env: CodexEnv {
                home: folder.to_owned(),
                credentials: FromEnvironment::Remove,
            },
        }
    }

    /// The clock is paused: it moves on once nothing but a timer is left to wait for.
    #[tokio::test(start_paused = true)]
    async fn a_list_of_threads_leaves_codex_the_time_to_start() {
        let temp = tempfile::tempdir().unwrap();
        let server = silent_codex(temp.path());
        let asked = time::Instant::now();

        let listed = past_sessions(&server, None, ProfileId::new(1)).await;

        assert!(matches!(listed, Err(HelperError::NotStarted)), "{listed:?}");
        assert!(asked.elapsed() >= START_TIMEOUT, "{:?}", asked.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_codex_that_starts_and_lists_nothing_is_given_up() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("answered");
        let first = format!(
            r#"read -r line || exit; echo '{{"id":1,"result":{{}}}}'; touch '{}'"#,
            marker.display()
        );
        let server = codex_script(temp.path(), &first);
        let asked = time::Instant::now();

        let listing = past_sessions(&server, None, ProfileId::new(1));
        let listed = test_script::clock_held_until(marker, listing).await;

        assert!(matches!(listed, Err(HelperError::TimedOut)), "{listed:?}");
        assert!(asked.elapsed() >= LIST_TIME, "{:?}", asked.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_codex_that_never_answers_is_given_up() {
        let temp = tempfile::tempdir().unwrap();
        let server = silent_codex(temp.path());

        let models = models(&server, None).await;

        assert!(matches!(models, Err(HelperError::TimedOut)), "{models:?}");
    }
}
