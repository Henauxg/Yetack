//! `tasks.json`: the scheduled tasks, with their next and last runs.

use std::path::Path;

use cockpit_protocol::{MAX_RUN_HISTORY, Task, TaskId};
use serde::{Deserialize, Serialize};

use crate::store::atomic_file;
use crate::store::store_error::StoreError;

/// The tasks, oldest first, and the id the next one gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TasksFile {
    /// Kept with the tasks, so that an id never comes back.
    pub(crate) next_id: TaskId,
    pub(crate) tasks: Vec<Task>,
}

impl Default for TasksFile {
    fn default() -> Self {
        Self {
            next_id: TaskId::new(1),
            tasks: Vec::new(),
        }
    }
}

impl TasksFile {
    /// The file at `path`, or no task when it does not exist. A file edited by hand gets its
    /// tasks by id, a `next_id` above each of their ids, and its [`MAX_RUN_HISTORY`] newest runs. A
    /// file of a daemon that kept the last run alone starts each task's runs with it.
    pub(crate) fn load(path: &Path) -> Result<Self, StoreError> {
        let mut file: Self = atomic_file::read_json(path)?;
        file.tasks.sort_by_key(|task| task.id);
        for task in &mut file.tasks {
            if task.runs.is_empty() {
                task.runs.extend(task.last_run.clone());
            }
            task.runs.truncate(MAX_RUN_HISTORY);
        }
        let ids: Vec<TaskId> = file.tasks.iter().map(|task| task.id).collect();
        file.number_above(ids);
        Ok(file)
    }

    /// Moves `next_id` above each of `ids`.
    pub(crate) fn number_above(&mut self, ids: impl IntoIterator<Item = TaskId>) {
        if let Some(highest) = ids.into_iter().max() {
            // At `u32::MAX`, `take_id` finds no id left.
            self.next_id = self.next_id.max(highest.next().unwrap_or(highest));
        }
    }

    pub(crate) fn save(&self, path: &Path) -> Result<(), StoreError> {
        atomic_file::write_json(path, self)
    }

    /// Takes the next id. `None` when no id is left.
    pub(crate) fn take_id(&mut self) -> Option<TaskId> {
        let id = self.next_id;
        self.next_id = id.next()?;
        Some(id)
    }

    pub(crate) fn get(&self, id: TaskId) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: TaskId) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::{
        AccountId, AgentId, Effort, KeepRuns, LastRunWorks, MissedRun, PermissionMode, RunOutcome,
        RunsIn, Schedule, TaskRun, TaskSpec, TaskTime, TaskZone, Timestamp, Weekday,
    };

    use super::*;

    /// A tasks file as the daemon writes it. No field is `null`, so a field that no longer reads
    /// back fails the test.
    const TASKS_JSON: &str = r#"{
  "next_id": 4,
  "tasks": [
    {
      "id": 3,
      "spec": {
        "name": "Deps update",
        "prompt": "Update the dependencies.",
        "model": "sonnet",
        "effort": "high",
        "mode": "acceptEdits",
        "runs_in": {
          "kind": "new_agent",
          "account": 2,
          "folder": "/srv/shop",
          "if_last_run_works": "skip",
          "keep": "last_five"
        },
        "when": {
          "kind": "weekly",
          "days": [
            "monday",
            "friday"
          ],
          "time": {
            "hour": 2,
            "minute": 0
          }
        },
        "zone": {
          "name": "Europe/Paris",
          "offset_seconds": 3600
        },
        "if_missed": "run_once"
      },
      "paused": true,
      "paused_because": "its agent was closed",
      "next_run": 1700010060000,
      "last_run": {
        "at": 1700000000000,
        "outcome": {
          "kind": "started",
          "agent": 7
        }
      },
      "runs": [
        {
          "at": 1700000000000,
          "outcome": {
            "kind": "started",
            "agent": 7
          }
        },
        {
          "at": 1699913600000,
          "outcome": {
            "kind": "skipped",
            "reason": "the last run still works"
          }
        },
        {
          "at": 1699827200000,
          "outcome": {
            "kind": "failed",
            "reason": "the folder /srv/shop no longer exists"
          }
        }
      ],
      "image_count": 2
    }
  ]
}
"#;

    fn sample() -> TasksFile {
        let started = TaskRun {
            at: Timestamp::from_unix_millis(1_700_000_000_000),
            outcome: RunOutcome::Started {
                agent: AgentId::new(7),
            },
        };
        TasksFile {
            next_id: TaskId::new(4),
            tasks: vec![Task {
                id: TaskId::new(3),
                spec: TaskSpec {
                    name: "Deps update".to_owned(),
                    prompt: "Update the dependencies.".to_owned(),
                    model: Some("sonnet".to_owned()),
                    effort: Some(Effort::High),
                    mode: Some(PermissionMode::AcceptEdits),
                    runs_in: RunsIn::NewAgent {
                        account: AccountId::new(2),
                        folder: PathBuf::from("/srv/shop"),
                        if_last_run_works: LastRunWorks::Skip,
                        keep: KeepRuns::LastFive,
                    },
                    when: Schedule::Weekly {
                        days: vec![Weekday::Monday, Weekday::Friday],
                        time: TaskTime::new(2, 0),
                    },
                    zone: TaskZone {
                        name: Some("Europe/Paris".to_owned()),
                        offset_seconds: 3600,
                    },
                    if_missed: MissedRun::RunOnce,
                },
                paused: true,
                paused_because: Some("its agent was closed".to_owned()),
                next_run: Some(Timestamp::from_unix_millis(1_700_010_060_000)),
                last_run: Some(started.clone()),
                runs: vec![
                    started,
                    TaskRun {
                        at: Timestamp::from_unix_millis(1_699_913_600_000),
                        outcome: RunOutcome::Skipped {
                            reason: "the last run still works".to_owned(),
                        },
                    },
                    TaskRun {
                        at: Timestamp::from_unix_millis(1_699_827_200_000),
                        outcome: RunOutcome::Failed {
                            reason: "the folder /srv/shop no longer exists".to_owned(),
                        },
                    },
                ],
                image_count: 2,
            }],
        }
    }

    #[test]
    fn reads_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tasks.json");
        std::fs::write(&path, TASKS_JSON).unwrap();

        assert_eq!(TasksFile::load(&path).unwrap(), sample());
    }

    #[test]
    fn writes_the_saved_format() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tasks.json");

        sample().save(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), TASKS_JSON);
    }

    /// A file edited by hand, with a `next_id` below its ids.
    #[test]
    fn a_next_id_below_the_ids_moves_above_them() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tasks.json");
        let mut file = sample();
        file.next_id = TaskId::new(1);
        file.save(&path).unwrap();

        let mut loaded = TasksFile::load(&path).unwrap();

        assert_eq!(loaded.take_id(), Some(TaskId::new(4)));
        assert_eq!(loaded.take_id(), Some(TaskId::new(5)));
    }

    /// A daemon that kept the last run alone wrote no `runs`.
    #[test]
    fn a_file_without_runs_starts_them_with_the_last_run() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tasks.json");
        let mut older = sample();
        older.tasks[0].runs.clear();
        older.save(&path).unwrap();

        let loaded = TasksFile::load(&path).unwrap();

        assert_eq!(loaded.tasks[0].runs, older.tasks[0].last_run.as_slice());
    }

    /// A file edited by hand, with more runs than a task keeps.
    #[test]
    fn a_file_with_too_many_runs_keeps_the_newest() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tasks.json");
        let mut edited = sample();
        let newest = edited.tasks[0].runs[0].clone();
        edited.tasks[0].runs = (0_u64..)
            .take(MAX_RUN_HISTORY + 5)
            .map(|days_before| TaskRun {
                at: Timestamp::from_unix_millis(newest.at.unix_millis() - 86_400_000 * days_before),
                ..newest.clone()
            })
            .collect();
        edited.save(&path).unwrap();

        let loaded = TasksFile::load(&path).unwrap();

        assert_eq!(
            loaded.tasks[0].runs,
            edited.tasks[0].runs[..MAX_RUN_HISTORY]
        );
    }

    #[test]
    fn a_missing_file_holds_no_task() {
        let temp = tempfile::tempdir().unwrap();

        let file = TasksFile::load(&temp.path().join("tasks.json")).unwrap();

        assert_eq!(file, TasksFile::default());
    }
}
