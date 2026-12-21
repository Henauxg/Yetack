//! `claude.defaults`: the model and the effort Claude Code gives a new agent, as a `claude`
//! started for that question alone answers `get_settings` (module `claude_probe`).

use cockpit_protocol::{ClaudeDefaults, ClaudeDefaultsParams, ErrorBody, ErrorCode, ResponseBody};
use serde_json::Value;

use crate::harness::{HarnessKind, HarnessRequest};
use crate::hub::agents::{self, respond};
use crate::hub::input::Reply;
use crate::hub::state::Hub;

impl Hub {
    pub(super) fn claude_defaults(&self, params: ClaudeDefaultsParams, reply: Reply) {
        let probe = params
            .model
            .as_deref()
            .map_or(Ok(()), agents::check_model)
            .and_then(|()| self.probe(params.profile, params.folder, params.model));
        let probe = match probe {
            Ok(probe) => probe,
            Err(error) => return respond(reply, Err(error)),
        };
        tokio::spawn(probe.ask(
            HarnessRequest::AppliedSettings,
            defaults,
            |answer| async move {
                respond(reply, answer);
            },
        ));
    }
}

fn defaults(body: Value) -> Result<ResponseBody, ErrorBody> {
    let applied = HarnessKind::Claude
        .read_applied_settings(&body)
        .map_err(|error| ErrorBody::new(ErrorCode::HarnessFailed, error))?;
    Ok(ResponseBody::ClaudeDefaults(ClaudeDefaults {
        model: applied.model,
        effort: applied.effort,
    }))
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::Effort;

    use super::*;

    #[test]
    fn the_answer_gives_the_model_and_the_level_it_knows() {
        let answer = |effort: &str| {
            let body = serde_json::json!({
                "effective": {},
                "applied": {"model": "claude-opus-5-5", "effort": effort},
            });
            defaults(body).unwrap()
        };

        assert_eq!(
            answer("high"),
            ResponseBody::ClaudeDefaults(ClaudeDefaults {
                model: Some("claude-opus-5-5".to_owned()),
                effort: Some(Effort::High),
            })
        );
        assert_eq!(
            answer("ultra"),
            ResponseBody::ClaudeDefaults(ClaudeDefaults {
                model: Some("claude-opus-5-5".to_owned()),
                effort: None,
            })
        );
    }

    #[test]
    fn an_answer_that_does_not_read_is_claudes_failure() {
        let answer = defaults(serde_json::json!({"applied": "none"}));

        assert_eq!(answer.unwrap_err().code, ErrorCode::HarnessFailed);
    }
}
