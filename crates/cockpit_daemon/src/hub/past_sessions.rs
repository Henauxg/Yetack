//! The past sessions of the "Resume a session" tab: the list, the sessions older than it, one
//! session by its id, and the search in their text. Each reads files off the hub. Codex and an ACP
//! profile's program keep their own sessions, and list them.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cockpit_protocol::{
    ErrorBody, ErrorCode, HarnessKind, MAX_SEARCH_QUERY_CHARS, MIN_SEARCH_QUERY_CHARS, PastSession,
    Profile, ProfileId, ResponseBody, SessionCount, SessionCursor, SessionId, SessionLookupParams,
    SessionMatch, SessionSearchParams, SessionSearchProgress, SessionsOlderParams,
};
use tokio::sync::mpsc;
use tokio::time;

use crate::blocking::{self, Scope};
use crate::harness::acp::{self, AcpCommand};
use crate::harness::codex::{self, CodexServer};
use crate::hub::closed_choices::ClosedPlaces;
use crate::hub::input::{HubInput, Reply};
use crate::hub::state::Hub;
use crate::hub::{agents, errors, start};
use crate::session_search::{self, SEARCH_LIMITS, Search};
use crate::sessions::{self, FoundSession, MAX_SESSIONS, ProfileFolder, SessionPast};

/// How long past its own time limit a search may run before its answer gives up on it: the
/// search checks its time between lines, and a file system that does not answer holds it.
const SEARCH_GRACE: Duration = Duration::from_secs(5);

/// A request that waits for the sessions a program keeps.
pub(crate) struct ListWait {
    purpose: ListedFor,
    reply: Reply,
}

/// What a list of the sessions a program keeps is for.
#[derive(Debug)]
enum ListedFor {
    /// `sessions.older`.
    Page { after: Option<SessionCursor> },
    /// `sessions.resume` of a session the daemon does not know, asked at `asked_at`.
    Resume {
        session: SessionId,
        asked_at: Instant,
    },
}

/// How to ask a profile's program for the sessions it keeps.
enum SessionLister {
    Codex {
        server: CodexServer,
        /// The folder it runs in.
        folder: Option<PathBuf>,
    },
    Acp(Box<AcpCommand>),
}

impl SessionLister {
    async fn list(self, profile: ProfileId) -> Result<Vec<PastSession>, ErrorBody> {
        let listed = match self {
            Self::Codex { server, folder } => {
                codex::helper::past_sessions(&server, folder.as_deref(), profile)
                    .await
                    .map_err(|error| error.to_string())
            }
            Self::Acp(command) => acp::helper::past_sessions(*command, profile)
                .await
                .map_err(|error| error.to_string()),
        };
        listed.map_err(|error| ErrorBody::new(ErrorCode::HarnessFailed, error))
    }
}

/// Whether the program keeps its own sessions and lists them. The daemon reads those of Claude
/// Code from their files.
pub(super) fn keeps_sessions(harness: HarnessKind) -> bool {
    match harness {
        HarnessKind::ClaudeCode => false,
        HarnessKind::Codex | HarnessKind::Acp => true,
    }
}

/// Where a search sends its progress: the connection that asked.
pub(crate) type SearchProgress = mpsc::Sender<SessionSearchProgress>;

impl Hub {
    pub(super) fn sessions_list(&self, reply: Reply) {
        let folders = self.profile_folders();
        let closed = self.closed_choices.places();
        self.read_sessions(reply, move || {
            let mut listing = sessions::list(&folders);
            place(&closed, &mut listing.sessions);
            ResponseBody::Sessions {
                sessions: listing.sessions,
                totals: Some(listing.totals),
            }
        });
    }

    pub(super) fn sessions_older(&mut self, params: SessionsOlderParams, reply: Reply) {
        let profile = match self.profile(params.profile) {
            Ok(profile) => profile,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        if keeps_sessions(profile.harness) {
            return self.program_sessions_older(&profile, params.after, reply);
        }
        let folder = ProfileFolder {
            profile: profile.id,
            folder: profile.folder,
        };
        let closed = self.closed_choices.places();
        self.read_sessions(reply, move || {
            let mut page = sessions::older(&folder, params.after.as_ref());
            place(&closed, &mut page.sessions);
            let count = SessionCount {
                profile: folder.profile,
                sessions: page.total,
            };
            ResponseBody::Sessions {
                sessions: page.sessions,
                totals: Some(vec![count]),
            }
        });
    }

    /// A page of the sessions a profile's program keeps. The first page asks the program, and the
    /// next ones come from its answer.
    fn program_sessions_older(
        &mut self,
        profile: &Profile,
        after: Option<SessionCursor>,
        reply: Reply,
    ) {
        match self.program_sessions.get(&profile.id) {
            Some(listed) if after.is_some() => {
                let answer = self.program_page(profile.id, listed, after.as_ref());
                agents::respond(reply, Ok(answer));
            }
            _ => self.list_program_sessions(profile, ListedFor::Page { after }, reply),
        }
    }

    fn program_page(
        &self,
        profile: ProfileId,
        listed: &[PastSession],
        after: Option<&SessionCursor>,
    ) -> ResponseBody {
        let mut sessions = page(listed, after);
        place(&self.closed_choices.places(), &mut sessions);
        let count = SessionCount {
            profile,
            sessions: u32::try_from(listed.len()).unwrap_or(u32::MAX),
        };
        ResponseBody::Sessions {
            sessions,
            totals: Some(vec![count]),
        }
    }

    fn session_lister(&self, profile: &Profile) -> Result<SessionLister, ErrorBody> {
        match profile.harness {
            HarnessKind::ClaudeCode => {
                Err(errors::internal("Claude Code lists no sessions".to_owned()))
            }
            HarnessKind::Codex => Ok(SessionLister::Codex {
                server: self.codex_server(profile),
                folder: self.home.clone(),
            }),
            HarnessKind::Acp => {
                let command = self.acp_helper_command(profile)?;
                Ok(SessionLister::Acp(Box::new(command)))
            }
        }
    }

    /// Runs the profile's program for the sessions it keeps, or waits for the one that lists them
    /// already. The hub hears back in [`Hub::program_sessions_listed`].
    fn list_program_sessions(&mut self, profile: &Profile, purpose: ListedFor, reply: Reply) {
        let lister = match self.session_lister(profile) {
            Ok(lister) => lister,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let waiting = self.program_lists.entry(profile.id).or_default();
        waiting.push(ListWait { purpose, reply });
        if waiting.len() > 1 {
            return;
        }
        let asked = Box::new(profile.clone());
        let probes = Arc::clone(&self.harness_probes);
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let listed = match probes.acquire_owned().await {
                Ok(_permit) => lister.list(asked.id).await,
                Err(_) => Err(errors::stopping()),
            };
            // The hub is gone once the daemon stops, and the requests that wait with it.
            let _ = inputs
                .send(HubInput::ProgramSessionsListed { asked, listed })
                .await;
        });
    }

    /// The program of the profile `asked` listed its sessions, or could not. When the profile has
    /// another program by now, that one is asked.
    pub(super) fn program_sessions_listed(
        &mut self,
        asked: &Profile,
        listed: Result<Vec<PastSession>, ErrorBody>,
    ) {
        let waiting = self.program_lists.remove(&asked.id).unwrap_or_default();
        let listed = match self.profile(asked.id) {
            Ok(profile) if profile.program != asked.program => {
                for ListWait { purpose, reply } in waiting {
                    self.list_program_sessions(&profile, purpose, reply);
                }
                return;
            }
            Ok(_) => listed,
            Err(gone) => Err(gone),
        };
        let listed = match listed {
            Ok(mut listed) => {
                // The program may tell a folder of the machine a session came from. Its agent had
                // one here, and no agent can start in the others.
                place(&self.closed_choices.places(), &mut listed);
                listed.retain(|session| session.folder.is_absolute());
                listed
            }
            Err(error) => {
                for ListWait { reply, .. } in waiting {
                    agents::respond(reply, Err(error.clone()));
                }
                return;
            }
        };
        for ListWait { purpose, reply } in waiting {
            match purpose {
                ListedFor::Page { after } => {
                    let answer = self.program_page(asked.id, &listed, after.as_ref());
                    agents::respond(reply, Ok(answer));
                }
                ListedFor::Resume { session, asked_at } => {
                    match listed.iter().find(|listed| listed.id == session) {
                        Some(found) => self.take_up(found.clone(), asked_at, reply),
                        None => agents::respond(reply, Err(no_such_session())),
                    }
                }
            }
        }
        self.program_sessions.insert(asked.id, listed);
    }

    /// Resumes a session a profile's program keeps: one of a closed agent or of the last list,
    /// else the program is asked.
    pub(super) fn resume_program_session(
        &mut self,
        profile: &Profile,
        session: SessionId,
        reply: Reply,
    ) {
        let asked_at = Instant::now();
        let known = self
            .closed_choices
            .program_session(&session, profile.id)
            .or_else(|| {
                let mut listed = self.program_sessions.get(&profile.id)?.iter();
                listed.find(|listed| listed.id == session).cloned()
            });
        match known {
            Some(found) => self.take_up(found, asked_at, reply),
            None => {
                let purpose = ListedFor::Resume { session, asked_at };
                self.list_program_sessions(profile, purpose, reply);
            }
        }
    }

    /// Resolves the session's folder in a task, which hands the session back to the hub.
    fn take_up(&self, session: PastSession, asked_at: Instant, reply: Reply) {
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let folder = start::resolve(session.folder.clone()).await;
            let past = SessionPast::kept_by_program();
            let found = FoundSession { session, past };
            hand_over(&inputs, found, folder, asked_at, reply).await;
        });
    }

    pub(super) fn sessions_lookup(&self, params: SessionLookupParams, reply: Reply) {
        let id = params.session;
        if !sessions::is_session_id(id.as_str()) {
            return agents::respond(reply, Err(not_a_session_id()));
        }
        let folders = self.profile_folders();
        let closed = self.closed_choices.places();
        self.read_sessions(reply, move || {
            let mut found = sessions::lookup(&folders, &id);
            place(&closed, &mut found);
            ResponseBody::Sessions {
                sessions: found,
                totals: None,
            }
        });
    }

    /// Reads sessions off the hub, within the sessions' time, and answers with them.
    fn read_sessions(&self, reply: Reply, read: impl FnOnce() -> ResponseBody + Send + 'static) {
        tokio::spawn(async move {
            let deadline = time::Instant::now() + sessions::READ_TIME;
            let result = blocking::run(deadline, Scope::Sessions, read)
                .await
                .map_err(|error| error.to_error_body());
            agents::respond(reply, result);
        });
    }

    /// Runs a search off the hub, which sends its progress to `progress` and stops once `cancel`
    /// is set, then answers with every match.
    pub(super) fn sessions_search(
        &self,
        params: SessionSearchParams,
        cancel: Arc<AtomicBool>,
        progress: SearchProgress,
        reply: Reply,
    ) {
        let profile = match self.profile(params.profile) {
            Ok(profile) => profile,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let query = session_search::query_words(&params.query);
        let length = query.chars().count();
        if !(MIN_SEARCH_QUERY_CHARS..=MAX_SEARCH_QUERY_CHARS).contains(&length) {
            let message = format!(
                "a search takes {MIN_SEARCH_QUERY_CHARS} to {MAX_SEARCH_QUERY_CHARS} characters, not {length}"
            );
            return agents::respond(
                reply,
                Err(ErrorBody::new(ErrorCode::InvalidRequest, message)),
            );
        }
        let folder = ProfileFolder {
            profile: profile.id,
            folder: profile.folder,
        };
        let closed = self.closed_choices.places();
        let given_up = Arc::clone(&cancel);
        tokio::spawn(async move {
            let deadline = time::Instant::now() + SEARCH_LIMITS.time + SEARCH_GRACE;
            let searching = blocking::run(deadline, Scope::Sessions, move || {
                let search = Search {
                    id: params.search,
                    profile: &folder,
                    query: &query,
                    scope: params.scope,
                    limits: SEARCH_LIMITS,
                    cancel: &cancel,
                };
                let mut report = |mut sent: SessionSearchProgress| {
                    place_matches(&closed, &mut sent.found);
                    progress.blocking_send(sent).is_ok()
                };
                let mut end = session_search::run(&search, &mut report);
                place_matches(&closed, &mut end.found);
                end
            });
            let result = match searching.await {
                Ok(end) => Ok(ResponseBody::SessionSearchEnded(end)),
                Err(error) => {
                    // A thread the file system holds sends no progress after this answer.
                    given_up.store(true, Ordering::Relaxed);
                    Err(error.to_error_body())
                }
            };
            agents::respond(reply, result);
        });
    }
}

/// Gives the hub the session `sessions.resume` found, whose folder is resolved.
pub(super) async fn hand_over(
    inputs: &mpsc::Sender<HubInput>,
    found: FoundSession,
    folder: Result<PathBuf, ErrorBody>,
    asked_at: Instant,
    reply: Reply,
) {
    let input = HubInput::SessionFound {
        found: Box::new(found),
        folder,
        asked_at,
        reply,
    };
    if let Err(unsent) = inputs.send(input).await
        && let HubInput::SessionFound { reply, .. } = unsent.0
    {
        agents::respond(reply, Err(errors::stopping()));
    }
}

pub(super) fn no_such_session() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "no such session".to_owned())
}

fn not_a_session_id() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::InvalidRequest,
        "a Claude session id is a UUID".to_owned(),
    )
}

/// The sessions after `cursor`, or the first ones, of `sessions`, which go newest first.
fn page(sessions: &[PastSession], cursor: Option<&SessionCursor>) -> Vec<PastSession> {
    let after = |session: &&PastSession| {
        cursor.is_none_or(|cursor| {
            (session.last_activity, &session.id) < (cursor.last_activity, &cursor.id)
        })
    };
    let sessions = sessions.iter().filter(after);
    sessions.take(MAX_SESSIONS).cloned().collect()
}

/// Gives each session the place its last agent closed in, when the daemon keeps one.
fn place(closed: &ClosedPlaces, sessions: &mut [PastSession]) {
    for session in sessions {
        closed.place(session);
    }
}

fn place_matches(closed: &ClosedPlaces, matches: &mut [SessionMatch]) {
    for found in matches {
        closed.place(&mut found.session);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cockpit_protocol::{
        AcpProgram, CredentialSource, ModelServerLogin, ProfileAddParams, ProfileChangeParams,
        Request, ResponseResult,
    };
    use tokio::sync::oneshot;

    use super::*;

    fn missing_program(name: &str) -> AcpProgram {
        serde_json::from_value(serde_json::json!({"command": name, "folder_variables": []}))
            .unwrap()
    }

    async fn acp_profile(hub: &mut Hub, folder: &Path) -> ProfileId {
        let (reply, added) = oneshot::channel();
        let params = ProfileAddParams {
            name: "Local".to_owned(),
            folder: Some(folder.join("home")),
            credentials: CredentialSource::SignIn,
            harness: HarnessKind::Acp,
            program: Some(missing_program("no-such-agent-a")),
            model_server: None,
            model_server_login: ModelServerLogin::Placeholder,
        };
        hub.profiles_add(params, reply);
        let Ok(ResponseResult::Ok(ResponseBody::Profile(added))) = added.await else {
            panic!("expected the profile to be added");
        };
        added.profile.id
    }

    fn first_page(hub: &mut Hub, profile: ProfileId) -> oneshot::Receiver<ResponseResult> {
        let (reply, answered) = oneshot::channel();
        let params = SessionsOlderParams {
            profile,
            after: None,
        };
        hub.request(Request::SessionsOlder(params), reply);
        answered
    }

    /// A program that never answers must not take every place the other harnesses' questions need.
    #[tokio::test]
    async fn a_profile_asked_twice_at_once_starts_its_program_once() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.path().join("state"));
        let profile = acp_profile(&mut hub, temp.path()).await;

        let answers = [first_page(&mut hub, profile), first_page(&mut hub, profile)];
        for answer in answers {
            let failed = hub.await_answer(&mut inputs, answer).await.unwrap_err();
            assert_eq!(failed.code, ErrorCode::HarnessFailed);
        }

        // One run answered both. Another would still report: without the hub, the inputs close only
        // once every run has.
        drop(hub);
        let left = time::timeout(Duration::from_secs(10), inputs.recv())
            .await
            .expect("a task kept the hub's inputs open");
        assert!(left.is_none(), "the program ran once more");
    }

    #[tokio::test]
    async fn a_program_changed_while_the_last_one_lists_is_asked_in_its_place() {
        let temp = tempfile::tempdir().unwrap();
        let (mut hub, mut inputs) = Hub::for_tests_with_inputs(&temp.path().join("state"));
        let profile = acp_profile(&mut hub, temp.path()).await;
        let mut answered = first_page(&mut hub, profile);

        let (reply, changed) = oneshot::channel();
        let change = ProfileChangeParams {
            profile,
            name: None,
            credentials: None,
            program: Some(missing_program("no-such-agent-b")),
            model_server: None,
            model_server_login: None,
        };
        hub.profiles_change(change, reply);
        assert!(matches!(changed.await, Ok(ResponseResult::Ok(_))));
        let listed = inputs.recv().await.unwrap();
        hub.handle(listed);

        assert!(answered.try_recv().is_err(), "the new program is asked");
        let failed = hub.await_answer(&mut inputs, answered).await.unwrap_err();
        assert_eq!(failed.code, ErrorCode::HarnessFailed);
    }
}
