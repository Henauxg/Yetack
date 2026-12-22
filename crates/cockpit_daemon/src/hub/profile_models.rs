//! `profiles.models`: the models a profile's agents can run on, as a `codex` started for that
//! question alone lists them.

use std::sync::Arc;

use cockpit_protocol::{ErrorBody, ErrorCode, ProfileId, ResponseBody};

use crate::harness::codex::helper;
use crate::hub::agents::respond;
use crate::hub::errors;
use crate::hub::input::Reply;
use crate::hub::state::Hub;

impl Hub {
    /// Asks a `codex` of the profile in a task, which answers by itself.
    pub(super) fn profiles_models(&self, id: ProfileId, reply: Reply) {
        let server = match self.codex_server_of(id, "Claude Code lists no models") {
            Ok(server) => server,
            Err(error) => return respond(reply, Err(error)),
        };
        let home = self.home.clone();
        let probes = Arc::clone(&self.harness_probes);
        tokio::spawn(async move {
            let Ok(_permit) = probes.acquire_owned().await else {
                return respond(reply, Err(errors::stopping()));
            };
            let models = helper::models(&server, home.as_deref()).await;
            let answer = models
                .map(ResponseBody::Models)
                .map_err(|error| ErrorBody::new(ErrorCode::HarnessFailed, error.to_string()));
            respond(reply, answer);
        });
    }
}
