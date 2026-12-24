//! `account-spend.json`: what each profile's agents spent, at API prices, since its count
//! started.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use cockpit_protocol::{CostUsd, ProfileId, ProfileSpend, Timestamp};
use serde::{Deserialize, Serialize};

use crate::store::atomic_file;
use crate::store::store_error::StoreError;

/// Each profile's count, by profile.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct SpendFile {
    pub(crate) counts: BTreeMap<ProfileId, ProfileSpend>,
}

/// The file as JSON, a list of the profiles' counts.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(rename = "accounts")]
    profiles: Vec<StoredCount>,
}

#[derive(Serialize, Deserialize)]
struct StoredCount {
    #[serde(rename = "account")]
    profile: ProfileId,
    spent: CostUsd,
    since: Timestamp,
}

impl SpendFile {
    /// The file at `path`, or no count when it does not exist.
    pub(crate) fn load(path: &Path) -> Result<Self, StoreError> {
        let stored: Stored = atomic_file::read_json(path)?;
        let counts = stored
            .profiles
            .into_iter()
            .map(|count| {
                let spend = ProfileSpend {
                    spent: count.spent,
                    since: count.since,
                };
                (count.profile, spend)
            })
            .collect();
        Ok(Self { counts })
    }

    /// Writes the file without waiting for the disk, at each turn's end: a crash of the machine
    /// may lose the last turns' costs.
    pub(crate) fn save(&self, path: &Path) -> io::Result<()> {
        let profiles = self
            .counts
            .iter()
            .map(|(profile, spend)| StoredCount {
                profile: *profile,
                spent: spend.spent,
                since: spend.since,
            })
            .collect();
        let bytes = serde_json::to_vec_pretty(&Stored { profiles })?;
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
        let count = |spent, since| ProfileSpend {
            spent: CostUsd::new(spent),
            since: Timestamp::from_unix_millis(since),
        };
        SpendFile {
            counts: BTreeMap::from([
                (ProfileId::DEFAULT, count(12.5, 1_700_000_000_000)),
                (ProfileId::new(3), count(0.0, 1_700_000_500_000)),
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
