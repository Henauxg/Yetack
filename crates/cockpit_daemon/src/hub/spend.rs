//! What each account's agents spent, at API prices, as this daemon counts it from each turn's
//! cost, and `accounts.reset_spend`. `account-spend.json` keeps the counts across restarts.

use std::path::Path;

use cockpit_protocol::{AccountId, AccountSpend, CostUsd, ErrorBody, Event, ResponseBody};

use crate::hub::errors;
use crate::hub::state::{self, Hub};
use crate::store::{LogName, SpendFile};

impl Hub {
    /// The account's count, which starts now when the account has none yet.
    pub(super) fn spend_or_start(&mut self, account: AccountId) -> AccountSpend {
        if let Some(spend) = self.spend.counts.get(&account) {
            return *spend;
        }
        let spend = started_now();
        self.spend.counts.insert(account, spend);
        self.save_spend();
        spend
    }

    /// Adds what one of the account's agents spent, and tells the clients.
    pub(super) fn spend_counted(&mut self, account: AccountId, cost: CostUsd) {
        let mut spend = self.spend_or_start(account);
        spend.spent = CostUsd::new(spend.spent.get() + cost.get());
        self.spend.counts.insert(account, spend);
        self.save_spend();
        self.emit(
            LogName::Daemon,
            Event::AccountSpendChanged { account, spend },
        );
    }

    /// Starts the account's count again from zero, now. Nothing changes when the count cannot
    /// be saved.
    pub(super) fn reset_spend(&mut self, account: AccountId) -> Result<ResponseBody, ErrorBody> {
        self.account(account)?;
        let spend = started_now();
        let mut reset = self.spend.clone();
        reset.counts.insert(account, spend);
        reset
            .save(&self.state.spend_file())
            .map_err(|error| errors::internal(format!("cannot save the spend: {error}")))?;
        self.spend = reset;
        self.emit(
            LogName::Daemon,
            Event::AccountSpendChanged { account, spend },
        );
        Ok(ResponseBody::Done)
    }

    /// Forgets the count of an account that is removed.
    pub(super) fn forget_spend(&mut self, account: AccountId) {
        if self.spend.counts.remove(&account).is_some() {
            self.save_spend();
        }
    }

    fn save_spend(&self) {
        if let Err(error) = self.spend.save(&self.state.spend_file()) {
            tracing::error!(%error, "cannot save the accounts' spend");
        }
    }
}

/// The counts the state folder keeps. A file that does not read gives none, and is written again
/// at the next count.
pub(super) fn load_spend(path: &Path) -> SpendFile {
    SpendFile::load(path).unwrap_or_else(|error| {
        tracing::error!(error = %errors::chain(&error), "cannot read the accounts' spend");
        SpendFile::default()
    })
}

fn started_now() -> AccountSpend {
    AccountSpend {
        spent: CostUsd::default(),
        since: state::now(),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ErrorCode, Frame, Timestamp};
    use tokio::sync::mpsc;

    use super::*;
    use crate::store::StateDir;

    /// The frames the client got, as text.
    fn sent(frames: &mut mpsc::Receiver<Frame>) -> Vec<String> {
        let mut sent = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            sent.push(String::from_utf8_lossy(frame.as_bytes()).into_owned());
        }
        sent
    }

    fn spend_events(sent: &[String]) -> usize {
        sent.iter()
            .filter(|frame| frame.contains(r#""type":"account_spend_changed""#))
            .count()
    }

    /// Each count adds up and tells the clients, from the time the first one started, and a
    /// restarted daemon reads it back.
    #[test]
    fn the_costs_add_up_and_outlive_the_daemon() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let mut hub = Hub::for_tests(&state);
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let work = AccountId::new(2);

        hub.spend_counted(AccountId::DEFAULT, CostUsd::new(0.25));
        let first = hub.spend_or_start(AccountId::DEFAULT);
        hub.spend_counted(AccountId::DEFAULT, CostUsd::new(0.5));
        hub.spend_counted(work, CostUsd::new(1.0));
        let sent = sent(&mut frames);
        let counts = hub.spend.counts.clone();
        drop(hub);
        let restarted = Hub::for_tests(&state);

        assert_eq!(spend_events(&sent), 3, "{sent:?}");
        assert_eq!(counts[&AccountId::DEFAULT].spent, CostUsd::new(0.75));
        assert_eq!(counts[&AccountId::DEFAULT].since, first.since);
        assert_eq!(counts[&work].spent, CostUsd::new(1.0));
        assert_eq!(restarted.spend.counts, counts);
    }

    #[test]
    fn a_reset_starts_from_zero_now_and_tells_the_clients() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let mut hub = Hub::for_tests(&state);
        let (client, mut frames) = mpsc::channel(16);
        hub.clients.push(client);
        let before = AccountSpend {
            spent: CostUsd::new(3.0),
            since: Timestamp::from_unix_millis(1_700_000_000_000),
        };
        hub.spend.counts.insert(AccountId::DEFAULT, before);

        let reset = hub.reset_spend(AccountId::DEFAULT);
        let unknown = hub.reset_spend(AccountId::new(9));
        let sent = sent(&mut frames);
        let after = hub.spend_or_start(AccountId::DEFAULT);

        assert_eq!(reset, Ok(ResponseBody::Done));
        assert_eq!(unknown.unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(spend_events(&sent), 1, "{sent:?}");
        assert_eq!(after.spent, CostUsd::new(0.0));
        assert!(after.since > before.since);
        let saved = SpendFile::load(&StateDir::create(&state).unwrap().spend_file()).unwrap();
        assert_eq!(saved.counts[&AccountId::DEFAULT], after);
        assert!(!saved.counts.contains_key(&AccountId::new(9)));
    }

    #[test]
    fn a_count_that_does_not_read_starts_again() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("account-spend.json");
        std::fs::write(&path, "{not json").unwrap();

        let loaded = load_spend(&path);

        assert!(loaded.counts.is_empty());
    }
}
