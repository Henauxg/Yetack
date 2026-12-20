//! `account-spend.json`: what each account's agents spent, at API prices, since its count
//! started.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use cockpit_protocol::{AccountId, AccountSpend, CostUsd, Timestamp};
use serde::{Deserialize, Serialize};

use crate::store::atomic_file;
use crate::store::store_error::StoreError;

/// Each account's count, by account.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct SpendFile {
    pub(crate) counts: BTreeMap<AccountId, AccountSpend>,
}

/// The file as JSON, a list of the accounts' counts.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    accounts: Vec<StoredCount>,
}

#[derive(Serialize, Deserialize)]
struct StoredCount {
    account: AccountId,
    spent: CostUsd,
    since: Timestamp,
}

impl SpendFile {
    /// The file at `path`, or no count when it does not exist.
    pub(crate) fn load(path: &Path) -> Result<Self, StoreError> {
        let stored: Stored = atomic_file::read_json(path)?;
        let counts = stored
            .accounts
            .into_iter()
            .map(|count| {
                let spend = AccountSpend {
                    spent: count.spent,
                    since: count.since,
                };
                (count.account, spend)
            })
            .collect();
        Ok(Self { counts })
    }

    /// Writes the file without waiting for the disk, at each turn's end: a crash of the machine
    /// may lose the last turns' costs.
    pub(crate) fn save(&self, path: &Path) -> io::Result<()> {
        let accounts = self
            .counts
            .iter()
            .map(|(account, spend)| StoredCount {
                account: *account,
                spent: spend.spent,
                since: spend.since,
            })
            .collect();
        let bytes = serde_json::to_vec_pretty(&Stored { accounts })?;
        atomic_file::write_bytes_unsynced(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file as the daemon writes it.
    const SPEND_JSON: &str = r#"{
  "accounts": [
    {
      "account": 0,
      "spent": 12.5,
      "since": 1700000000000
    },
    {
      "account": 3,
      "spent": 0.0,
      "since": 1700000500000
    }
  ]
}"#;

    fn file() -> SpendFile {
        let count = |spent, since| AccountSpend {
            spent: CostUsd::new(spent),
            since: Timestamp::from_unix_millis(since),
        };
        SpendFile {
            counts: BTreeMap::from([
                (AccountId::DEFAULT, count(12.5, 1_700_000_000_000)),
                (AccountId::new(3), count(0.0, 1_700_000_500_000)),
            ]),
        }
    }

    #[test]
    fn the_file_reads_back_as_written() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("account-spend.json");

        file().save(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), SPEND_JSON);
        assert_eq!(SpendFile::load(&path).unwrap(), file());
    }

    #[test]
    fn a_missing_file_holds_no_count() {
        let temp = tempfile::tempdir().unwrap();

        let loaded = SpendFile::load(&temp.path().join("account-spend.json")).unwrap();

        assert!(loaded.counts.is_empty());
    }
}
