//! Scheduled tasks: saved prompts that a machine's daemon runs on a schedule, so they run with
//! the app closed. Each run starts a new agent, or sends the prompt to an existing agent.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::VariantArray;
use thiserror::Error;

use crate::agent::{Effort, PermissionMode};
use crate::ids::{AgentId, ProfileId, TaskId};
use crate::schedule::{Schedule, ScheduleError, TaskZone};
use crate::time::Timestamp;
use crate::transcript::{Image, MAX_PROMPT_IMAGE_BYTES, MAX_PROMPT_IMAGES_BYTES};

/// The most tasks a daemon keeps: every change sends them all.
pub const MAX_TASKS: usize = 50;
/// The longest task name, which a run agent's title holds with its day.
pub const MAX_TASK_NAME_CHARS: usize = 100;
/// The longest prompt of a task, written as JSON: every change sends every task's prompt.
pub const MAX_TASK_PROMPT_BYTES: usize = 32 * 1024;
/// The longest time zone name: the IANA ones stay under 40, and every change sends every task.
pub const MAX_ZONE_NAME_CHARS: usize = 64;
/// The most images a task's prompt holds.
pub const MAX_TASK_IMAGES: usize = 10;
/// How many run agents "Keep the last 5" keeps.
pub const KEPT_RUNS: usize = 5;
/// How many of its latest runs a task keeps, for its page.
pub const MAX_RUN_HISTORY: usize = 10;

/// A task as the daemon keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub spec: TaskSpec,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Why the daemon paused the task by itself, as when its agent closed. `None` when the user
    /// paused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_because: Option<String>,
    /// When the task runs next, on the daemon's clock. `None` while paused, and for a single run
    /// whose time came.
    pub next_run: Option<Timestamp>,
    /// The first of `runs`, for an app that predates them.
    pub last_run: Option<TaskRun>,
    /// The latest runs, newest first, at most [`MAX_RUN_HISTORY`]. Empty when missing, as from a
    /// daemon that predates them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TaskRun>,
    /// How many images the prompt holds. The daemon keeps them apart, since every change sends
    /// every task: `tasks.images` answers them. 0 when missing, as from a daemon that predates
    /// them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub image_count: u32,
}

/// What the user sets in a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSpec {
    /// The daemon trims it, and refuses it empty or over [`MAX_TASK_NAME_CHARS`] characters.
    pub name: String,
    /// Sent as the agent's message. Refused empty or over [`MAX_TASK_PROMPT_BYTES`].
    pub prompt: String,
    /// `None` keeps Claude Code's default, as do `effort` and `mode`.
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub mode: Option<PermissionMode>,
    pub runs_in: RunsIn,
    pub when: Schedule,
    pub zone: TaskZone,
    #[serde(default)]
    pub if_missed: MissedRun,
}

/// Where each run goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunsIn {
    /// Each run starts a new agent, titled after the task and its day.
    NewAgent {
        /// `account` in the tasks an older daemon saved.
        #[serde(alias = "account")]
        profile: ProfileId,
        /// Absolute, on the daemon's machine.
        folder: PathBuf,
        #[serde(default)]
        if_last_run_works: LastRunWorks,
        #[serde(default)]
        keep: KeepRuns,
    },
    /// Each run sends the prompt to this agent, after resuming it when it exited.
    Agent {
        agent: AgentId,
        #[serde(default)]
        if_agent_works: AgentWorks,
    },
}

/// A new agent's run is due while the agent of the last run works or waits for the user.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum LastRunWorks {
    #[default]
    Skip,
    RunAnyway,
}

/// A run is due while the existing agent works or waits for the user.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentWorks {
    /// The prompt waits for the turn's end, as a queued prompt does.
    #[default]
    SendAfterTurn,
    Skip,
}

/// A run's time passed while the daemon was not running, or the machine slept.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum MissedRun {
    /// One run as the daemon comes back, however many times passed.
    #[default]
    RunOnce,
    Skip,
}

/// Which run agents the daemon keeps.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, VariantArray,
)]
#[serde(rename_all = "snake_case")]
pub enum KeepRuns {
    #[default]
    All,
    /// The last [`KEPT_RUNS`] runs' agents, and any older one that needs the user, is marked to
    /// handle, or works.
    LastFive,
}

/// The task a run comes from, named as it was when the run went, so that what the run sent still
/// names a task deleted or renamed since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOf {
    pub task: TaskId,
    pub name: String,
}

/// A run of a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRun {
    /// When the run was due, or asked for with `tasks.run_now`.
    pub at: Timestamp,
    pub outcome: RunOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunOutcome {
    /// The new agent started with the prompt, or the existing agent got it.
    Started { agent: AgentId },
    /// A rule skipped the run.
    Skipped { reason: String },
    /// The run could not start, as when its folder or its profile is gone. The task stays
    /// active.
    Failed { reason: String },
}

/// Why a task cannot be saved, apart from what only the daemon can check.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TaskError {
    #[error("give the task a name")]
    NoName,
    #[error("the name has {0} characters, more than {MAX_TASK_NAME_CHARS}")]
    LongName(usize),
    #[error("write the prompt the task sends")]
    NoPrompt,
    #[error("the prompt is longer than {} KiB", MAX_TASK_PROMPT_BYTES / 1024)]
    LongPrompt,
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error("that time has passed")]
    Passed,
    #[error("the time zone's name has {0} characters, more than {MAX_ZONE_NAME_CHARS}")]
    LongZone(usize),
    #[error("a task holds at most {MAX_TASK_IMAGES} images, not {0}")]
    ManyImages(usize),
    #[error("image {number} is larger than {} MiB, the most Claude reads", MAX_PROMPT_IMAGE_BYTES / (1024 * 1024))]
    LargeImage { number: usize },
    #[error("the images are larger than {} MiB together", MAX_PROMPT_IMAGES_BYTES / (1024 * 1024))]
    HeavyImages,
}

impl TaskSpec {
    /// Refuses a name or a prompt that is empty or too long, a zone name over
    /// [`MAX_ZONE_NAME_CHARS`], a schedule that does not exist, and a single run whose time passed
    /// at `now`.
    pub fn check(&self, now: Timestamp) -> Result<(), TaskError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(TaskError::NoName);
        }
        let chars = name.chars().count();
        if chars > MAX_TASK_NAME_CHARS {
            return Err(TaskError::LongName(chars));
        }
        if self.prompt.trim().is_empty() {
            return Err(TaskError::NoPrompt);
        }
        let encoded = serde_json::to_string(&self.prompt).map_or(usize::MAX, |text| text.len());
        if encoded > MAX_TASK_PROMPT_BYTES {
            return Err(TaskError::LongPrompt);
        }
        let zone_chars = self
            .zone
            .name
            .as_deref()
            .map_or(0, |name| name.chars().count());
        if zone_chars > MAX_ZONE_NAME_CHARS {
            return Err(TaskError::LongZone(zone_chars));
        }
        self.when.check()?;
        if self.when.next_after(&self.zone.time_zone(), now).is_none() {
            return Err(TaskError::Passed);
        }
        Ok(())
    }
}

/// `tasks.save`: a new task without `task`, else the task to replace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSaveParams {
    pub task: Option<TaskId>,
    pub spec: TaskSpec,
    /// The prompt's images, in place of the task's. `None` keeps the images it has, and a new
    /// task then has none. An older daemon ignores the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<Image>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskParams {
    pub task: TaskId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPauseParams {
    pub task: TaskId,
    pub paused: bool,
}

/// Refuses more than [`MAX_TASK_IMAGES`] images, an image over [`MAX_PROMPT_IMAGE_BYTES`], and
/// images over [`MAX_PROMPT_IMAGES_BYTES`] of base64 together.
pub fn check_task_images(images: &[Image]) -> Result<(), TaskError> {
    if images.len() > MAX_TASK_IMAGES {
        return Err(TaskError::ManyImages(images.len()));
    }
    if let Some(index) = images
        .iter()
        .position(|image| image.data.decoded_len() > MAX_PROMPT_IMAGE_BYTES)
    {
        return Err(TaskError::LargeImage { number: index + 1 });
    }
    let total: usize = images.iter().map(|image| image.data.as_str().len()).sum();
    if total > MAX_PROMPT_IMAGES_BYTES {
        return Err(TaskError::HeavyImages);
    }
    Ok(())
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl Task {
    /// Replaces each agent id the task carries with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        self.spec.map_agents(&map);
        for run in self.last_run.iter_mut().chain(&mut self.runs) {
            if let RunOutcome::Started { agent } = &mut run.outcome {
                *agent = map(*agent);
            }
        }
    }
}

impl TaskSpec {
    /// Replaces the existing agent's id with `map` of it.
    pub fn map_agents(&mut self, map: impl Fn(AgentId) -> AgentId) {
        if let RunsIn::Agent { agent, .. } = &mut self.runs_in {
            *agent = map(*agent);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::base64_bytes::Base64;
    use crate::schedule::TaskTime;
    use crate::transcript::ImageMediaType;

    use super::*;

    fn spec() -> TaskSpec {
        TaskSpec {
            name: "Deps update".to_owned(),
            prompt: "Update the dependencies.".to_owned(),
            model: None,
            effort: None,
            mode: None,
            runs_in: RunsIn::NewAgent {
                profile: ProfileId::DEFAULT,
                folder: PathBuf::from("/srv/shop"),
                if_last_run_works: LastRunWorks::Skip,
                keep: KeepRuns::All,
            },
            when: Schedule::Daily {
                time: TaskTime::new(2, 0),
            },
            zone: TaskZone {
                name: Some("Europe/Paris".to_owned()),
                offset_seconds: 3600,
            },
            if_missed: MissedRun::RunOnce,
        }
    }

    #[test]
    fn a_task_needs_a_name_and_a_prompt_of_bounded_size() {
        let now = Timestamp::from_unix_millis(1_800_000_000_000);
        let blank_name = TaskSpec {
            name: "  ".to_owned(),
            ..spec()
        };
        let long_name = TaskSpec {
            name: "x".repeat(MAX_TASK_NAME_CHARS + 1),
            ..spec()
        };
        let blank_prompt = TaskSpec {
            prompt: "\n".to_owned(),
            ..spec()
        };
        let long_prompt = TaskSpec {
            prompt: "x".repeat(MAX_TASK_PROMPT_BYTES),
            ..spec()
        };

        assert_eq!(spec().check(now), Ok(()));
        assert_eq!(blank_name.check(now), Err(TaskError::NoName));
        assert_eq!(
            long_name.check(now),
            Err(TaskError::LongName(MAX_TASK_NAME_CHARS + 1))
        );
        assert_eq!(blank_prompt.check(now), Err(TaskError::NoPrompt));
        assert_eq!(long_prompt.check(now), Err(TaskError::LongPrompt));
    }

    #[test]
    fn a_zone_name_is_at_most_64_characters() {
        let now = Timestamp::from_unix_millis(1_800_000_000_000);
        let zone = |chars: usize| TaskSpec {
            zone: TaskZone {
                name: Some("x".repeat(chars)),
                offset_seconds: 0,
            },
            ..spec()
        };

        assert_eq!(zone(MAX_ZONE_NAME_CHARS).check(now), Ok(()));
        assert_eq!(
            zone(MAX_ZONE_NAME_CHARS + 1).check(now),
            Err(TaskError::LongZone(MAX_ZONE_NAME_CHARS + 1))
        );
    }

    /// An image whose base64 text is `bytes` long, as a PNG.
    fn image(bytes: usize) -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("A".repeat(bytes)),
        }
    }

    #[test]
    fn a_tasks_images_keep_a_prompts_limits_and_fit_a_frame() {
        let file_limit = MAX_PROMPT_IMAGE_BYTES / 3 * 4;
        let at_the_limit = vec![image(file_limit), image(4)];
        let large = vec![image(4), image(file_limit + 4)];
        let many = vec![image(4); MAX_TASK_IMAGES + 1];
        // Each under the file limit, together over the frame's share.
        let heavy = vec![image(file_limit); 3];

        assert_eq!(check_task_images(&at_the_limit), Ok(()));
        assert_eq!(
            check_task_images(&large),
            Err(TaskError::LargeImage { number: 2 })
        );
        assert_eq!(
            check_task_images(&many),
            Err(TaskError::ManyImages(MAX_TASK_IMAGES + 1))
        );
        assert_eq!(check_task_images(&heavy), Err(TaskError::HeavyImages));
    }
}
