//! An agent's program that opens no session, for the list of those it keeps.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::time::Duration;

use acp_protocol::{
    AgentMessage, ClientMessage, ClientRequest, ListedSession, RequestId, RpcError, SessionList,
    SessionListParams,
};
use cockpit_protocol::{PastSession, ProfileId, SessionId, Timestamp};
use serde_json::Value;
use tokio::time;

use crate::harness::acp::{AcpCommand, wire};
use crate::harness::helper_process::HelperProcess;
use crate::sessions;

/// How long the program has to start and list its sessions. A first start can take most of a
/// minute.
const LIST_TIME: Duration = Duration::from_secs(90);
const MAX_PAGES: usize = 50;
/// The most sessions the daemon keeps of a list.
const MAX_LISTED: usize = 2_000;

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
    #[error("{0}")]
    Refused(String),
}

struct Helper {
    process: HelperProcess,
    requests: i64,
}

impl Helper {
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
    let listed = async {
        let prepared = tokio::task::spawn_blocking(move || command.prepare()).await;
        let (_, command) = prepared.map_err(io::Error::other)?;
        let mut helper = Helper {
            process: HelperProcess::start(command?)?,
            requests: 0,
        };
        let listed = list(&mut helper, sign_in).await;
        helper.process.end().await;
        listed
    };
    let listed = time::timeout(LIST_TIME, listed)
        .await
        .unwrap_or(Err(HelperError::TimedOut))?;
    let mut sessions: Vec<PastSession> = listed
        .into_iter()
        .filter_map(|session| past_session(session, profile))
        .collect();
    sessions.sort_by(|left, right| {
        (right.last_activity, &right.id).cmp(&(left.last_activity, &left.id))
    });
    Ok(sessions)
}

async fn list(helper: &mut Helper, sign_in: String) -> Result<Vec<ListedSession>, HelperError> {
    let answer = helper.ask(wire::initialize()).await?;
    let capabilities = wire::read_initialize(answer)
        .map_err(HelperError::Refused)?
        .capabilities;
    if !capabilities.session.list {
        return Err(HelperError::NoList);
    }
    if !capabilities.load_session && !capabilities.session.resume {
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
        let page = match helper.ask(ClientRequest::SessionList(params)).await? {
            Ok(body) => SessionList::try_from(body)
                .map_err(|error| HelperError::Refused(error.to_string()))?,
            Err(error) if error.code == RpcError::AUTH_REQUIRED => {
                return Err(HelperError::Refused(sign_in));
            }
            Err(error) => return Err(HelperError::Refused(wire::told(&error))),
        };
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

/// `None` for a session in no folder of this machine, which no agent can start in.
fn past_session(listed: ListedSession, profile: ProfileId) -> Option<PastSession> {
    if !listed.cwd.is_absolute() {
        return None;
    }
    let title = listed
        .title
        .map(|title| sessions::shorten(&sessions::one_line(&title)))
        .filter(|title| !title.is_empty());
    Some(PastSession {
        id: SessionId::new(listed.session_id.as_str().to_owned()),
        title: title.unwrap_or_else(|| untitled(&listed.cwd)),
        last_activity: listed
            .updated_at
            .and_then(|text| read_time(&text))
            .unwrap_or(Timestamp::from_unix_millis(0)),
        folder: listed.cwd,
        turns: 0,
        first_prompt: None,
        profile,
    })
}

fn untitled(folder: &Path) -> String {
    cockpit_protocol::default_title(None, folder)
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
        let mut sessions = listed.sessions.into_iter();
        past_session(sessions.next().unwrap(), ProfileId::new(1))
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
        assert_eq!(bare.title, untitled(Path::new(folder)));
        assert_eq!(bare.last_activity.unix_millis(), 0);
        assert_eq!(read(json!({"sessionId": "s1", "cwd": "shop"})), None);
    }
}
