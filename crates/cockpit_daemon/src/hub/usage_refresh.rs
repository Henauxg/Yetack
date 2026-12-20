//! `accounts.refresh_usage`: an account's plan usage, as a `claude` started for that question
//! alone answers `get_usage` (module `claude_probe`), without spending tokens.

use std::path::PathBuf;

use cockpit_protocol::{AccountId, ErrorBody, ErrorCode, ResponseBody};
use serde_json::Value;

use crate::harness::{HarnessKind, HarnessRequest, PlanUsageRead};
use crate::hub::agents::respond;
use crate::hub::errors;
use crate::hub::input::{HubInput, Reply};
use crate::hub::state::Hub;

impl Hub {
    /// Asks a `claude` of the account, in the home folder, for the plan usage. The hub applies
    /// the answer once it comes, and answers then. An account whose folder does not exist is not
    /// asked: `claude` would make the folder, and it holds no login.
    pub(super) fn accounts_refresh_usage(&self, account: AccountId, reply: Reply) {
        let probe = self
            .home
            .clone()
            .ok_or_else(|| errors::internal("the daemon has no home folder".to_owned()))
            .and_then(|home| self.probe(account, home, None));
        let probe = match probe {
            Ok(probe) => probe,
            Err(error) => return respond(reply, Err(error)),
        };
        // The default account's folder may be missing while its login is elsewhere.
        let folder = match self.account(account) {
            Ok(found) if !found.id.is_default() => Some(found.folder),
            Ok(_) => None,
            Err(error) => return respond(reply, Err(error)),
        };
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            if let Some(folder) = folder
                && !folder_exists(folder).await
            {
                return respond(reply, Err(no_folder()));
            }
            probe
                .ask(
                    HarnessRequest::PlanUsage,
                    usage_limits,
                    move |read| async move {
                        let input = HubInput::UsageRead {
                            account,
                            read,
                            reply,
                        };
                        if let Err(unsent) = inputs.send(input).await
                            && let HubInput::UsageRead { reply, .. } = unsent.0
                        {
                            respond(reply, Err(errors::stopping()));
                        }
                    },
                )
                .await;
        });
    }

    /// Applies the plan usage `get_usage` gave, and tells the clients even when it did not
    /// change, since the time it was read did. An account removed meanwhile keeps none.
    pub(super) fn usage_read(
        &mut self,
        account: AccountId,
        read: Result<PlanUsageRead, ErrorBody>,
        reply: Reply,
    ) {
        let applied = read.and_then(|read| {
            self.account(account)?;
            self.plan_usage_refreshed(account, &read);
            Ok(ResponseBody::Done)
        });
        respond(reply, applied);
    }
}

/// Whether `folder` is a folder, looked at off the hub: a stuck mount must not stop it.
async fn folder_exists(folder: PathBuf) -> bool {
    tokio::task::spawn_blocking(move || folder.is_dir())
        .await
        .unwrap_or(false)
}

fn no_folder() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::Unsupported,
        "the account's folder does not exist: sign in to it first".to_owned(),
    )
}

/// The windows of a `get_usage` answer, or `Unsupported` for a login without plan usage, such as
/// an API key's, or an answer that gives no window.
fn usage_limits(body: Value) -> Result<PlanUsageRead, ErrorBody> {
    let read = HarnessKind::Claude
        .read_plan_usage(&body)
        .map_err(|error| ErrorBody::new(ErrorCode::ClaudeFailed, error))?;
    match read {
        Some(read) => Ok(read),
        None => Err(ErrorBody::new(
            ErrorCode::Unsupported,
            "Claude Code reports no plan usage for this account's login".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Frame, UsageWindow};
    use serde_json::json;
    use tokio::sync::{mpsc, oneshot};

    use super::*;

    /// The frames the client got, as text.
    fn sent(frames: &mut mpsc::Receiver<Frame>) -> Vec<String> {
        let mut sent = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            sent.push(String::from_utf8_lossy(frame.as_bytes()).into_owned());
        }
        sent
    }

    fn limits() -> PlanUsageRead {
        let body = json!({
            "rate_limits_available": true,
            "rate_limits": {"seven_day": {"utilization": 30, "resets_at": "2027-01-15T08:00:00Z"}},
        });
        usage_limits(body).unwrap()
    }

    #[test]
    fn a_login_without_plan_usage_is_unsupported() {
        let api_key = json!({
            "subscription_type": null, "rate_limits_available": false, "rate_limits": null
        });
        let no_limits = json!({"rate_limits_available": true, "rate_limits": null});
        let unavailable = json!({"rate_limits_available": false, "rate_limits": {}});
        let no_window = json!({
            "rate_limits_available": true,
            "rate_limits": {"five_hour": null, "seven_day": {"utilization": null}, "extra_usage": {}},
        });

        let codes = [api_key, no_limits, unavailable, no_window]
            .map(|body| usage_limits(body).map(|_| ()).unwrap_err().code);

        assert_eq!(codes, [ErrorCode::Unsupported; 4]);
        assert_eq!(
            usage_limits(json!({"rate_limits": "none"}))
                .unwrap_err()
                .code,
            ErrorCode::ClaudeFailed
        );
    }

    /// The same numbers read twice tell the clients twice, the default account's with the event
    /// an older app reads, another account's with its own.
    #[test]
    fn each_read_tells_the_clients_and_answers_done() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let read = |hub: &mut Hub, account| {
            let (reply, answered) = oneshot::channel();
            hub.usage_read(account, Ok(limits()), reply);
            answered.blocking_recv().unwrap().into_result()
        };

        let first = read(&mut hub, AccountId::DEFAULT);
        let second = read(&mut hub, AccountId::DEFAULT);
        let unknown = read(&mut hub, AccountId::new(7));
        let sent = sent(&mut frames);

        assert_eq!(first, Ok(ResponseBody::Done));
        assert_eq!(second, Ok(ResponseBody::Done));
        assert_eq!(unknown.unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(
            sent.iter()
                .filter(|frame| frame.contains(r#""type":"plan_usage_changed""#))
                .count(),
            2,
            "{sent:?}"
        );
        assert_eq!(
            hub.plan_usage[&AccountId::DEFAULT].windows[&UsageWindow::SevenDay].utilization,
            Some(0.3)
        );
        assert!(!hub.plan_usage.contains_key(&AccountId::new(7)));
    }

    #[test]
    fn a_failed_read_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let mut hub = Hub::for_tests(&temp.path().join("state"));
        let (reply, answered) = oneshot::channel();

        let failure = ErrorBody::new(ErrorCode::Timeout, "too slow".to_owned());
        hub.usage_read(AccountId::DEFAULT, Err(failure.clone()), reply);

        assert_eq!(
            answered.blocking_recv().unwrap().into_result(),
            Err(failure)
        );
        assert!(hub.plan_usage.is_empty());
    }
}
