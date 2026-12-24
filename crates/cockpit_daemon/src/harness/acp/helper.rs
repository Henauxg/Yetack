//! A program of an ACP profile that runs for a question of the daemon's: which sessions it keeps,
//! or a copy of one.

use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use acp_protocol::{
    AgentCapabilities, AgentMessage, ClientMessage, ClientRequest, ListedSession, RequestId,
    RpcError, SessionAnswer, SessionId as AcpSessionId, SessionList, SessionListParams, SessionRef,
};
use cockpit_protocol::{ForkSupport, PastSession, ProfileId, SessionId, Timestamp};
use serde_json::Value;
use tokio::time;

use crate::harness::acp::{AcpCommand, wire};
use crate::harness::helper_process::HelperProcess;
use crate::harness::kept_session::{self, KeptSession, MAX_LISTED};

/// How long the program has to start and answer. A first start can take most of a minute.
const ANSWER_TIME: Duration = Duration::from_secs(90);
/// The longest id the daemon keeps of a session the program made.
const MAX_ID_BYTES: usize = 1024;
const MAX_PAGES: usize = 50;

#[derive(Debug, thiserror::Error)]
pub(crate) enum HelperError {
    #[error("cannot run the profile's program: {0}")]
    NotRun(#[from] io::Error),
    #[error("the profile's program exited before it answered")]
    Exited,
    #[error("the profile's program did not answer in time")]
    TimedOut,
    #[error("the profile's program does not list its past sessions")]
    NoList,
    #[error("the profile's program cannot take up a past session")]
    NoReturn,
    #[error("the profile's program does not fork a conversation")]
    NoFork,
    #[error("the profile's program made a fork that cannot be opened")]
    NoForkId,
    #[error("{0}")]
    Refused(String),
}

struct Helper {
    process: HelperProcess,
    requests: i64,
}

impl Helper {
    async fn start(command: AcpCommand) -> Result<Self, HelperError> {
        let prepared = tokio::task::spawn_blocking(move || command.prepare()).await;
        let (_, command) = prepared.map_err(io::Error::other)?;
        Ok(Self {
            process: HelperProcess::start(command?)?,
            requests: 0,
        })
    }

    async fn initialize(&mut self) -> Result<AgentCapabilities, HelperError> {
        let answer = self.ask(wire::initialize()).await?;
        let answer = wire::read_initialize(answer).map_err(HelperError::Refused)?;
        Ok(answer.capabilities)
    }

    async fn ask(
        &mut self,
        request: ClientRequest,
    ) -> Result<Result<Value, RpcError>, HelperError> {
        self.requests = self.requests.saturating_add(1);
        let id = RequestId::Number(self.requests);
        let message = ClientMessage::request(id.clone(), request);
        let line = message.to_line().map_err(io::Error::other)?;
        self.process.write(&line).await?;
        loop {
            let line = self.process.next_line().await?;
            match line.ok_or(HelperError::Exited)?.parse() {
                Ok(AgentMessage::Answer(answer)) if answer.id == id => return Ok(answer.result),
                Ok(_) => {}
                Err(error) => tracing::debug!(%error, "skipped a line from an ACP program"),
            }
        }
    }
}

/// The sessions the program of `command` keeps and can take up again, newest first, whatever their
/// folder.
pub(crate) async fn past_sessions(
    command: AcpCommand,
    profile: ProfileId,
) -> Result<Vec<PastSession>, HelperError> {
    let sign_in = command.opening.sign_in.clone();
    let listed = in_time(async {
        let mut helper = Helper::start(command).await?;
        let listed = list(&mut helper, &sign_in).await;
        helper.process.end().await;
        listed
    });
    let listed = listed.await?;
    let listed = listed.into_iter().map(kept_session);
    Ok(kept_session::past_sessions(listed, profile))
}

/// Has the program of `command` copy `session`, which works in `folder`, into a session of its own,
/// and gives that one's id. The program has exited then: another one can take the copy up.
pub(crate) async fn fork_session(
    command: AcpCommand,
    session: &SessionId,
    folder: PathBuf,
) -> Result<SessionId, HelperError> {
    let sign_in = command.opening.sign_in.clone();
    let source = SessionRef {
        session_id: AcpSessionId::new(session.as_str().to_owned()),
        cwd: folder,
        mcp_servers: Vec::new(),
    };
    in_time(async {
        let mut helper = Helper::start(command).await?;
        let forked = fork(&mut helper, source, &sign_in).await;
        helper.process.end().await;
        forked
    })
    .await
}

async fn in_time<T>(work: impl Future<Output = Result<T, HelperError>>) -> Result<T, HelperError> {
    time::timeout(ANSWER_TIME, work)
        .await
        .unwrap_or(Err(HelperError::TimedOut))
}

async fn fork(
    helper: &mut Helper,
    source: SessionRef,
    sign_in: &str,
) -> Result<SessionId, HelperError> {
    let capabilities = helper.initialize().await?;
    if !capabilities.session.fork {
        return Err(HelperError::NoFork);
    }
    // The fork's agent could not take it up.
    if !takes_up_sessions(capabilities) {
        return Err(HelperError::NoReturn);
    }
    let session = source.session_id.clone();
    let answer = helper.ask(ClientRequest::SessionFork(source)).await?;
    let body = answer.map_err(|error| refused(&error, sign_in))?;
    let answer = SessionAnswer::try_from(body);
    let answer = answer.map_err(|error| HelperError::Refused(error.to_string()))?;
    let made = answer.session_id.filter(|made| {
        let id = made.as_str();
        *made != session && !id.is_empty() && id.len() <= MAX_ID_BYTES
    });
    made.map(|made| SessionId::new(made.as_str().to_owned()))
        .ok_or(HelperError::NoForkId)
}

/// Whether [`fork_session`] can fork a session of a program with `capabilities`.
pub(crate) fn fork_support(capabilities: AgentCapabilities) -> ForkSupport {
    if capabilities.session.fork && takes_up_sessions(capabilities) {
        ForkSupport::Supported
    } else {
        ForkSupport::Unsupported
    }
}

fn takes_up_sessions(capabilities: AgentCapabilities) -> bool {
    capabilities.load_session || capabilities.session.resume
}

fn refused(error: &RpcError, sign_in: &str) -> HelperError {
    HelperError::Refused(if error.code == RpcError::AUTH_REQUIRED {
        sign_in.to_owned()
    } else {
        wire::told(error)
    })
}

async fn list(helper: &mut Helper, sign_in: &str) -> Result<Vec<ListedSession>, HelperError> {
    let capabilities = helper.initialize().await?;
    if !capabilities.session.list {
        return Err(HelperError::NoList);
    }
    if !takes_up_sessions(capabilities) {
        return Err(HelperError::NoReturn);
    }
    let mut sessions: Vec<ListedSession> = Vec::new();
    // A session can move to another page as it changes, and some programs ignore the cursor.
    let mut known = HashSet::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let params = SessionListParams {
            cursor: cursor.clone(),
        };
        let answer = helper.ask(ClientRequest::SessionList(params)).await?;
        let body = answer.map_err(|error| refused(&error, sign_in))?;
        let page =
            SessionList::try_from(body).map_err(|error| HelperError::Refused(error.to_string()))?;
        let before = sessions.len();
        let page_sessions = page.sessions.into_iter();
        sessions.extend(page_sessions.filter(|session| known.insert(session.session_id.clone())));
        let ended =
            sessions.len() == before || page.next_cursor.is_none() || page.next_cursor == cursor;
        if ended || sessions.len() >= MAX_LISTED {
            break;
        }
        cursor = page.next_cursor;
    }
    sessions.truncate(MAX_LISTED);
    Ok(sessions)
}

fn kept_session(listed: ListedSession) -> KeptSession {
    KeptSession {
        id: SessionId::new(listed.session_id.as_str().to_owned()),
        folder: listed.cwd,
        title: listed.title,
        first_prompt: None,
        last_activity: listed.updated_at.and_then(|text| read_time(&text)),
    }
}

fn read_time(text: &str) -> Option<Timestamp> {
    let time: jiff::Timestamp = text.parse().ok()?;
    let millis = u64::try_from(time.as_millisecond()).ok()?;
    Some(Timestamp::from_unix_millis(millis))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(listed: Value) -> Option<PastSession> {
        let listed = SessionList::try_from(json!({"sessions": [listed]})).unwrap();
        let sessions = listed.sessions.into_iter().map(kept_session);
        kept_session::past_sessions(sessions, ProfileId::new(1)).pop()
    }

    #[test]
    fn a_session_shows_as_far_as_its_program_tells() {
        let folder = if cfg!(windows) {
            r"C:\srv\shop"
        } else {
            "/srv/shop"
        };
        let told = read(
            json!({"sessionId": "s1", "cwd": folder, "title": " Fix\nthe cart ",
            "updatedAt": "2026-03-04T10:00:00.250Z"}),
        )
        .unwrap();
        let bare = read(json!({"sessionId": "s1", "cwd": folder, "title": "",
            "updatedAt": "yesterday"}))
        .unwrap();

        assert_eq!(told.title, "Fix the cart");
        assert_eq!(told.last_activity.unix_millis(), 1_772_618_400_250);
        assert_eq!(bare.title, "shop");
        assert_eq!(bare.last_activity.unix_millis(), 0);
    }
}
