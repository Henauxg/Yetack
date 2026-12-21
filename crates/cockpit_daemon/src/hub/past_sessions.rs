//! The past sessions of the "Resume a session" tab: the list, the sessions older than it, one
//! session by its id, and the search in their text. Each reads files off the hub.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cockpit_protocol::{
    ErrorBody, ErrorCode, MAX_SEARCH_QUERY_CHARS, MIN_SEARCH_QUERY_CHARS, PastSession,
    ResponseBody, SessionCount, SessionLookupParams, SessionMatch, SessionSearchParams,
    SessionSearchProgress, SessionsOlderParams,
};
use tokio::sync::mpsc;
use tokio::time;

use crate::blocking::{self, Scope};
use crate::hub::agents;
use crate::hub::closed_choices::ClosedFolders;
use crate::hub::input::Reply;
use crate::hub::state::Hub;
use crate::session_search::{self, SEARCH_LIMITS, Search};
use crate::sessions::{self, ProfileFolder};

/// How long past its own time limit a search may run before its answer gives up on it: the
/// search checks its time between lines, and a file system that does not answer holds it.
const SEARCH_GRACE: Duration = Duration::from_secs(5);

/// Where a search sends its progress: the connection that asked.
pub(crate) type SearchProgress = mpsc::Sender<SessionSearchProgress>;

impl Hub {
    pub(super) fn sessions_list(&self, reply: Reply) {
        let folders = self.profile_folders();
        let closed_in = self.closed_choices.folders();
        self.read_sessions(reply, move || {
            let mut listing = sessions::list(&folders);
            place(&closed_in, &mut listing.sessions);
            ResponseBody::Sessions {
                sessions: listing.sessions,
                totals: Some(listing.totals),
            }
        });
    }

    pub(super) fn sessions_older(&self, params: SessionsOlderParams, reply: Reply) {
        let profile = match self.profile(params.profile) {
            Ok(profile) => profile,
            Err(error) => return agents::respond(reply, Err(error)),
        };
        let folder = ProfileFolder {
            profile: profile.id,
            folder: profile.folder,
        };
        let closed_in = self.closed_choices.folders();
        self.read_sessions(reply, move || {
            let mut page = sessions::older(&folder, params.after.as_ref());
            place(&closed_in, &mut page.sessions);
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

    pub(super) fn sessions_lookup(&self, params: SessionLookupParams, reply: Reply) {
        let id = params.session;
        if !sessions::is_session_id(id.as_str()) {
            return agents::respond(reply, Err(not_a_session_id()));
        }
        let folders = self.profile_folders();
        let closed_in = self.closed_choices.folders();
        self.read_sessions(reply, move || {
            let mut found = sessions::lookup(&folders, &id);
            place(&closed_in, &mut found);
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
        let closed_in = self.closed_choices.folders();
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
                    place_matches(&closed_in, &mut sent.found);
                    progress.blocking_send(sent).is_ok()
                };
                let mut end = session_search::run(&search, &mut report);
                place_matches(&closed_in, &mut end.found);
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

fn not_a_session_id() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::InvalidRequest,
        "a Claude session id is a UUID".to_owned(),
    )
}

/// Gives each session the folder its last agent closed in, when the daemon keeps one.
fn place(closed_in: &ClosedFolders, sessions: &mut [PastSession]) {
    for session in sessions {
        if let Some(folder) = closed_in.get(&session.id, session.profile) {
            session.folder = folder.to_owned();
        }
    }
}

fn place_matches(closed_in: &ClosedFolders, matches: &mut [SessionMatch]) {
    for found in matches {
        if let Some(folder) = closed_in.get(&found.session.id, found.session.profile) {
            found.session.folder = folder.to_owned();
        }
    }
}
