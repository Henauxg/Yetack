//! `scheduled/<agent>.json`: an agent's scheduled prompts with their images, which stay out of
//! `agents.json`.

use std::io;
use std::path::Path;

use cockpit_protocol::{
    MessageOrigin, Prompt, RunOf, ScheduledPrompt, ScheduledPromptId, SendTrigger, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::store::atomic_file;
use crate::store::store_error::StoreError;

/// The prompts the daemon sends at a set time, soonest first, and the id the next one gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScheduledFile {
    /// Kept while the agent lives, so that an id never comes back for it.
    pub(crate) next_id: ScheduledPromptId,
    pub(crate) prompts: Vec<StoredPrompt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredPrompt {
    pub(crate) id: ScheduledPromptId,
    pub(crate) prompt: Prompt,
    pub(crate) at: Timestamp,
    pub(crate) trigger: SendTrigger,
    pub(crate) created_at: Timestamp,
    /// Why it could not go at its time. The tick leaves it then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failed: Option<String>,
    /// The task whose run sent it. `None` for a prompt of Send later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) task: Option<RunOf>,
}

impl Default for ScheduledFile {
    fn default() -> Self {
        Self {
            next_id: ScheduledPromptId::new(1),
            prompts: Vec::new(),
        }
    }
}

impl StoredPrompt {
    /// What its message says sent it.
    pub(crate) fn origin(&self) -> MessageOrigin {
        match &self.task {
            Some(run) => MessageOrigin::Task {
                task: run.task,
                name: run.name.clone(),
            },
            None => MessageOrigin::SendLater {
                set_at: self.created_at,
                trigger: self.trigger,
            },
        }
    }

    /// What the details show of it: its images stay in the daemon.
    pub(crate) fn summary(&self) -> ScheduledPrompt {
        ScheduledPrompt {
            id: self.id,
            text: self.prompt.text.clone(),
            image_count: u32::try_from(self.prompt.images.len()).unwrap_or(u32::MAX),
            at: self.at,
            trigger: self.trigger,
            created_at: self.created_at,
            failed: self.failed.clone(),
            task: self.task.clone(),
        }
    }
}

impl ScheduledFile {
    /// The file at `path`, or none scheduled when it does not exist. A file edited by hand gets
    /// its prompts soonest first, and a `next_id` above each of their ids.
    pub(crate) fn load(path: &Path) -> Result<Self, StoreError> {
        let mut file: Self = atomic_file::read_json(path)?;
        file.prompts.sort_by_key(|stored| (stored.at, stored.id));
        if let Some(highest) = file.prompts.iter().map(|stored| stored.id).max() {
            // At `u32::MAX`, `add` finds no id left.
            file.next_id = file.next_id.max(highest.next().unwrap_or(highest));
        }
        Ok(file)
    }

    pub(crate) fn save(&self, path: &Path) -> Result<(), StoreError> {
        atomic_file::write_json(path, self)
    }

    /// Deletes the file of an agent that leaves. A missing file is no error.
    pub(crate) fn remove(path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Adds a prompt in its place, soonest first, and returns its id. `None` when no id is left.
    pub(crate) fn add(
        &mut self,
        prompt: Prompt,
        at: Timestamp,
        trigger: SendTrigger,
        created_at: Timestamp,
        task: Option<RunOf>,
    ) -> Option<ScheduledPromptId> {
        let id = self.next_id;
        self.next_id = id.next()?;
        let place = self
            .prompts
            .partition_point(|stored| (stored.at, stored.id) <= (at, id));
        self.prompts.insert(
            place,
            StoredPrompt {
                id,
                prompt,
                at,
                trigger,
                created_at,
                failed: None,
                task,
            },
        );
        Some(id)
    }

    /// Puts back a prompt taken out, in its place.
    pub(crate) fn put_back(&mut self, stored: StoredPrompt) {
        let key = (stored.at, stored.id);
        let place = self
            .prompts
            .partition_point(|held| (held.at, held.id) <= key);
        self.prompts.insert(place, stored);
    }

    /// Marks the prompt `id` as failed with `reason`, or as ready to go with `None`. Returns
    /// whether it holds the prompt.
    pub(crate) fn set_failed(&mut self, id: ScheduledPromptId, reason: Option<String>) -> bool {
        let Some(stored) = self.prompts.iter_mut().find(|stored| stored.id == id) else {
            return false;
        };
        stored.failed = reason;
        true
    }

    /// Takes the prompt `id` out.
    pub(crate) fn take(&mut self, id: ScheduledPromptId) -> Option<StoredPrompt> {
        let index = self.prompts.iter().position(|stored| stored.id == id)?;
        Some(self.prompts.remove(index))
    }

    /// The prompts due at `now`, soonest first, without those that failed.
    pub(crate) fn due(&self, now: Timestamp) -> Vec<ScheduledPromptId> {
        self.prompts
            .iter()
            .take_while(|stored| stored.at <= now)
            .filter(|stored| stored.failed.is_none())
            .map(|stored| stored.id)
            .collect()
    }

    pub(crate) fn summaries(&self) -> Vec<ScheduledPrompt> {
        self.prompts.iter().map(StoredPrompt::summary).collect()
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Base64, Image, ImageMediaType, TaskId};

    use super::*;

    /// A scheduled file as the daemon writes it. No field is `null`, so a field that no longer
    /// reads back fails the test.
    const SCHEDULED_JSON: &str = r#"{
  "next_id": 4,
  "prompts": [
    {
      "id": 3,
      "prompt": {
        "text": "continue",
        "images": [
          {
            "media_type": "image/png",
            "data": "iVBORw0KGgo="
          }
        ]
      },
      "at": 1700010060000,
      "trigger": "limit_reset",
      "created_at": 1700000200000,
      "failed": "cannot start claude: the folder is gone"
    },
    {
      "id": 2,
      "prompt": {
        "text": "Check the staging certificates.",
        "images": []
      },
      "at": 1700010120000,
      "trigger": "time",
      "created_at": 1700010120000,
      "task": {
        "task": 5,
        "name": "Certificates"
      }
    }
  ]
}
"#;

    fn sample() -> ScheduledFile {
        ScheduledFile {
            next_id: ScheduledPromptId::new(4),
            prompts: vec![
                StoredPrompt {
                    id: ScheduledPromptId::new(3),
                    prompt: Prompt {
                        text: "continue".to_owned(),
                        images: vec![Image {
                            media_type: ImageMediaType::Png,
                            data: Base64::new("iVBORw0KGgo=".to_owned()),
                        }],
                    },
                    at: Timestamp::from_unix_millis(1_700_010_060_000),
                    trigger: SendTrigger::LimitReset,
                    created_at: Timestamp::from_unix_millis(1_700_000_200_000),
                    failed: Some("cannot start claude: the folder is gone".to_owned()),
                    task: None,
                },
                StoredPrompt {
                    id: ScheduledPromptId::new(2),
                    prompt: Prompt {
                        text: "Check the staging certificates.".to_owned(),
                        images: Vec::new(),
                    },
                    at: Timestamp::from_unix_millis(1_700_010_120_000),
                    trigger: SendTrigger::Time,
                    created_at: Timestamp::from_unix_millis(1_700_010_120_000),
                    failed: None,
                    task: Some(RunOf {
                        task: TaskId::new(5),
                        name: "Certificates".to_owned(),
                    }),
                },
            ],
        }
    }

    #[test]
    fn reads_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("2.json");
        std::fs::write(&path, SCHEDULED_JSON).unwrap();

        let file = ScheduledFile::load(&path).unwrap();

        assert_eq!(file, sample());
    }

    /// The details name the task that put a prompt there, and Send later's prompts name none.
    #[test]
    fn the_details_name_the_task_of_a_prompt() {
        let file = sample();

        let tasks: Vec<Option<RunOf>> = file
            .prompts
            .iter()
            .map(|stored| stored.summary().task)
            .collect();

        assert_eq!(
            tasks,
            [
                None,
                Some(RunOf {
                    task: TaskId::new(5),
                    name: "Certificates".to_owned(),
                }),
            ]
        );
    }

    #[test]
    fn writes_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("2.json");

        sample().save(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), SCHEDULED_JSON);
    }

    #[test]
    fn prompts_keep_the_soonest_first_and_ids_never_come_back() {
        let mut file = ScheduledFile::default();
        let prompt = |text: &str| Prompt {
            text: text.to_owned(),
            images: Vec::new(),
        };
        let at = Timestamp::from_unix_millis;

        let late = file.add(prompt("late"), at(3_000), SendTrigger::Time, at(0), None);
        let early = file.add(prompt("early"), at(1_000), SendTrigger::Time, at(0), None);
        let tied = file.add(prompt("tied"), at(1_000), SendTrigger::Time, at(0), None);
        file.take(early.unwrap());
        let again = file.add(prompt("again"), at(2_000), SendTrigger::Time, at(0), None);

        let order: Vec<&str> = file
            .prompts
            .iter()
            .map(|stored| stored.prompt.text.as_str())
            .collect();
        assert_eq!(order, ["tied", "again", "late"]);
        assert_eq!(again, Some(ScheduledPromptId::new(4)));
        assert_eq!(late, Some(ScheduledPromptId::new(1)));
        assert_eq!(tied, Some(ScheduledPromptId::new(3)));
        assert_eq!(file.due(at(2_000)), [tied.unwrap(), again.unwrap()]);
    }

    #[test]
    fn a_failed_prompt_is_not_due_until_it_is_ready_again() {
        let mut file = ScheduledFile::default();
        let at = Timestamp::from_unix_millis;
        let prompt = Prompt {
            text: "continue".to_owned(),
            images: Vec::new(),
        };
        let failed = file
            .add(prompt.clone(), at(1_000), SendTrigger::Time, at(0), None)
            .unwrap();
        let later = file
            .add(prompt, at(2_000), SendTrigger::Time, at(0), None)
            .unwrap();
        file.set_failed(failed, Some("cannot start claude".to_owned()));

        let while_failed = file.due(at(3_000));
        file.set_failed(failed, None);

        assert_eq!(while_failed, [later]);
        assert_eq!(file.due(at(3_000)), [failed, later]);
    }

    /// A file edited by hand, out of order and with a `next_id` below its ids.
    #[test]
    fn a_file_out_of_order_loads_soonest_first_with_a_fresh_next_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("2.json");
        let mut file = sample();
        file.prompts.truncate(1);
        let mut early = file.prompts[0].clone();
        early.failed = None;
        early.id = ScheduledPromptId::new(2);
        early.at = Timestamp::from_unix_millis(1_700_000_300_000);
        file.prompts.push(early);
        file.next_id = ScheduledPromptId::new(1);
        file.save(&path).unwrap();

        let mut loaded = ScheduledFile::load(&path).unwrap();
        let added = loaded.add(
            loaded.prompts[0].prompt.clone(),
            Timestamp::from_unix_millis(1_700_020_000_000),
            SendTrigger::Time,
            Timestamp::from_unix_millis(1_700_000_400_000),
            None,
        );

        let ids: Vec<u32> = loaded
            .prompts
            .iter()
            .map(|stored| stored.id.get())
            .collect();
        assert_eq!(ids, [2, 3, 4]);
        assert_eq!(added, Some(ScheduledPromptId::new(4)));
        assert_eq!(
            loaded.due(Timestamp::from_unix_millis(1_700_000_300_000)),
            [ScheduledPromptId::new(2)]
        );
    }

    #[test]
    fn a_missing_file_holds_nothing_and_removes_without_error() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("7.json");

        assert_eq!(
            ScheduledFile::load(&path).unwrap(),
            ScheduledFile::default()
        );
        ScheduledFile::remove(&path).unwrap();
    }
}
