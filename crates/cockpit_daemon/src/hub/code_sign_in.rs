//! `profiles.sign_in`: a sign-in to Codex from the app. A `codex` started for it alone gives an
//! address and a code, which the user types in a browser on any device. It runs until the sign-in
//! ends, is given up, or another one takes its place.

use std::path::PathBuf;
use std::time::Duration;

use cockpit_protocol::{ErrorBody, ErrorCode, Event, ProfileId, ResponseBody};
use tokio::sync::oneshot;
use tokio::time;

use crate::harness::codex::CodexServer;
use crate::harness::codex::helper::{HelperError, WaitingLogin};
use crate::hub::agents::respond;
use crate::hub::errors;
use crate::hub::input::{HubInput, Reply};
use crate::hub::state::Hub;
use crate::store::LogName;

/// How long a sign-in waits for the user. A code of OpenAI's lasts 15 minutes.
const SIGN_IN_TIME: Duration = Duration::from_secs(16 * 60);

/// A sign-in that waits for the user. Dropping it gives the sign-in up.
pub(super) struct CodeSignIn {
    /// Tells it from the one that takes its place.
    serial: u64,
    _given_up: oneshot::Sender<()>,
}

impl Hub {
    pub(super) fn profiles_sign_in(&mut self, id: ProfileId, reply: Reply) {
        let refusal = "sign in to Claude Code with its command in a terminal";
        let server = match self.codex_server_of(id, refusal) {
            Ok(server) => server,
            Err(error) => return respond(reply, Err(error)),
        };
        self.code_sign_ins_started = self.code_sign_ins_started.wrapping_add(1);
        let serial = self.code_sign_ins_started;
        let (keep, given_up) = oneshot::channel();
        let waiting = CodeSignIn {
            serial,
            _given_up: keep,
        };
        self.code_sign_ins.insert(id, waiting);
        let (home, inputs) = (self.home.clone(), self.inputs.clone());
        tokio::spawn(async move {
            let Some(result) = sign_in(&server, home, reply, given_up).await else {
                return;
            };
            let input = HubInput::CodeSignInEnded {
                profile: id,
                serial,
                error: result.err().map(|error| error.to_string()),
            };
            // The daemon may be stopping.
            let _ = inputs.send(input).await;
        });
    }

    pub(super) fn profiles_sign_in_cancel(&mut self, id: ProfileId) -> ResponseBody {
        self.code_sign_ins.remove(&id);
        ResponseBody::Done
    }

    /// Tells the clients how the sign-in went, and asks for the login again. After a success, the
    /// agents that waited for it go on.
    pub(super) fn code_sign_in_ended(
        &mut self,
        profile: ProfileId,
        serial: u64,
        error: Option<String>,
    ) {
        let current = self
            .code_sign_ins
            .get(&profile)
            .is_some_and(|waiting| waiting.serial == serial);
        if !current {
            return;
        }
        self.code_sign_ins.remove(&profile);
        if error.is_none() {
            self.end_waits_of(profile);
        }
        self.emit(
            LogName::Daemon,
            Event::ProfileSignInEnded { profile, error },
        );
        self.check_new_sign_in(profile);
    }
}

/// Answers `reply` with the address and the code, then waits for the sign-in to end. `None` when
/// nothing is left to tell: it did not start, or was given up.
async fn sign_in(
    server: &CodexServer,
    home: Option<PathBuf>,
    reply: Reply,
    mut given_up: oneshot::Receiver<()>,
) -> Option<Result<(), HelperError>> {
    let started = tokio::select! {
        started = start(server, home) => started,
        _ = &mut given_up => Err(errors::invalid("the sign-in was given up".to_owned())),
    };
    let waiting = match started {
        Ok(waiting) => waiting,
        Err(error) => {
            respond(reply, Err(error));
            return None;
        }
    };
    let answer = ResponseBody::CodeSignIn {
        url: waiting.login.verification_url.clone(),
        code: waiting.login.user_code.clone(),
    };
    respond(reply, Ok(answer));
    tokio::select! {
        ended = time::timeout(SIGN_IN_TIME, waiting.ended()) => {
            Some(ended.unwrap_or(Err(HelperError::CodeUnused)))
        }
        _ = given_up => None,
    }
}

async fn start(server: &CodexServer, home: Option<PathBuf>) -> Result<WaitingLogin, ErrorBody> {
    let failed = |error: String| ErrorBody::new(ErrorCode::HarnessFailed, error);
    let folder = server.clone();
    tokio::task::spawn_blocking(move || folder.make_home())
        .await
        .map_err(|error| errors::internal(error.to_string()))?
        .map_err(|error| failed(errors::chain(&error)))?;
    WaitingLogin::start(server, home.as_deref())
        .await
        .map_err(|error| failed(error.to_string()))
}
