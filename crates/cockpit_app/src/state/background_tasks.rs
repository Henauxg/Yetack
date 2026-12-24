//! The background tasks as the Running block shows them: its head, its rows and each row's words.

use std::cmp::Reverse;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus};

use crate::format;

/// The head of the background block and its badge: "Running" only while a task runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundHead {
    pub running: bool,
    pub title: &'static str,
    /// The badge's tooltip, before the summary.
    pub label: &'static str,
    pub summary: String,
    pub badge: String,
}

impl BackgroundHead {
    pub fn new(tasks: &[BackgroundTask]) -> Self {
        let count = |status: BackgroundTaskStatus| {
            tasks.iter().filter(|task| task.status == status).count()
        };
        let running = count(BackgroundTaskStatus::Running);
        if running > 0 {
            return Self {
                running: true,
                title: "Running",
                label: "Running in the background",
                summary: format!("{running} running"),
                badge: running.to_string(),
            };
        }
        let ended = [
            (BackgroundTaskStatus::Done, "done"),
            (BackgroundTaskStatus::Failed, "failed"),
            (BackgroundTaskStatus::Stopped, "stopped"),
        ];
        let counts: Vec<String> = ended
            .into_iter()
            .map(|(status, word)| (count(status), word))
            .filter(|(number, _)| *number > 0)
            .map(|(number, word)| format!("{number} {word}"))
            .collect();
        Self {
            running: false,
            title: "Background",
            label: "Background tasks",
            summary: counts.join(", "),
            badge: tasks.len().to_string(),
        }
    }
}

/// The block's rows: every running task in the order they started, and the finished ones, the
/// latest to end first, which the block folds away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundRows {
    pub running: Vec<BackgroundTask>,
    pub finished: Vec<BackgroundTask>,
}

impl BackgroundRows {
    pub fn new(tasks: Vec<BackgroundTask>) -> Self {
        let (mut running, mut finished): (Vec<BackgroundTask>, Vec<BackgroundTask>) = tasks
            .into_iter()
            .partition(|task| task.status == BackgroundTaskStatus::Running);
        running.sort_by_key(|task| task.started_at);
        finished.sort_by_key(|task| Reverse(task.ended_at.unwrap_or(task.started_at)));
        Self { running, finished }
    }

    /// The button that folds or unfolds the finished tasks: "Show 5 finished". `None` without one.
    pub fn fold_label(&self, unfolded: bool) -> Option<String> {
        match self.finished.len() {
            0 => None,
            _ if unfolded => Some("Show less".to_owned()),
            hidden => Some(format!("Show {hidden} finished")),
        }
    }
}

fn elapsed(task: &BackgroundTask, now: SystemTime) -> Option<Duration> {
    let end = match task.ended_at {
        Some(ended) => ended.to_system_time()?,
        None => now,
    };
    let start = task.started_at.to_system_time()?;
    // The daemon's clock may run ahead of this device's: a task that starts later than now has
    // just started.
    Some(end.duration_since(start).unwrap_or(Duration::ZERO))
}

/// How a task goes, or how it ended: "5 tool calls, 41 s", "Done in 12 s".
pub fn task_meta(task: &BackgroundTask, now: SystemTime) -> String {
    let time = elapsed(task, now)
        .map(|duration| format::duration(Duration::from_secs(duration.as_secs())))
        .unwrap_or_default();
    let calls = format::count(
        usize::try_from(task.tool_calls).unwrap_or(usize::MAX),
        "tool call",
        "tool calls",
    );
    match (task.status, task.kind) {
        (BackgroundTaskStatus::Running, BackgroundTaskKind::Agent) => format!("{calls}, {time}"),
        (BackgroundTaskStatus::Running, BackgroundTaskKind::Command) => format!("running, {time}"),
        (BackgroundTaskStatus::Stopped, _) => "Stopped".to_owned(),
        (BackgroundTaskStatus::Done, _) => format!("Done in {time}"),
        (BackgroundTaskStatus::Failed, _) => format!("Failed after {time}"),
    }
}

/// The class that colors a task's row by its status.
pub fn status_class(status: BackgroundTaskStatus) -> &'static str {
    match status {
        BackgroundTaskStatus::Running => "running",
        BackgroundTaskStatus::Stopped => "stopped",
        BackgroundTaskStatus::Done => "done",
        BackgroundTaskStatus::Failed => "failed",
    }
}

/// The name of a task's Stop button.
pub fn stop_label(task: &BackgroundTask) -> String {
    format!("Stop: {}", task.description)
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{BackgroundTaskId, Timestamp};

    use super::*;

    fn task(status: BackgroundTaskStatus, kind: BackgroundTaskKind) -> BackgroundTask {
        BackgroundTask {
            id: BackgroundTaskId::new("task-1".to_owned()),
            kind,
            description: "Review the parser".to_owned(),
            status,
            started_at: Timestamp::from_unix_millis(1_000_000),
            ended_at: None,
            tool_calls: 5,
            call: None,
        }
    }

    #[test]
    fn running_tasks_count_their_time_and_ended_ones_stop_counting() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_041);
        let agent = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Agent);
        let command = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Command);
        let mut done = task(BackgroundTaskStatus::Done, BackgroundTaskKind::Command);
        done.ended_at = Some(Timestamp::from_unix_millis(1_012_000));

        assert_eq!(task_meta(&agent, now), "5 tool calls, 41 s");
        assert_eq!(task_meta(&command, now), "running, 41 s");
        assert_eq!(task_meta(&done, now), "Done in 12 s");
    }

    #[test]
    fn a_task_started_by_a_clock_ahead_of_the_devices_reads_zero_seconds() {
        let behind = SystemTime::UNIX_EPOCH + Duration::from_secs(997);
        let command = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Command);

        assert_eq!(task_meta(&command, behind), "running, 0 s");
    }

    /// A task started and ended that many seconds after the epoch; `ended` is `None` while it runs.
    fn timed(
        id: &str,
        status: BackgroundTaskStatus,
        started: u64,
        ended: Option<u64>,
    ) -> BackgroundTask {
        BackgroundTask {
            id: BackgroundTaskId::new(id.to_owned()),
            started_at: Timestamp::from_unix_millis(started * 1_000),
            ended_at: ended.map(|ended| Timestamp::from_unix_millis(ended * 1_000)),
            ..task(status, BackgroundTaskKind::Agent)
        }
    }

    fn ids(tasks: &[BackgroundTask]) -> Vec<&str> {
        tasks.iter().map(|task| task.id.as_str()).collect()
    }

    #[test]
    fn running_tasks_come_as_they_started_and_the_latest_finished_first() {
        use BackgroundTaskStatus::{Done, Running, Stopped};
        // In the daemon's order: the order the tasks started.
        let tasks = vec![
            timed("early-done", Done, 10, Some(90)),
            timed("first-running", Running, 20, None),
            timed("late-done", Done, 30, Some(40)),
            timed("stopped", Stopped, 50, Some(60)),
            timed("second-running", Running, 70, None),
        ];

        let rows = BackgroundRows::new(tasks);

        assert_eq!(ids(&rows.running), ["first-running", "second-running"]);
        assert_eq!(ids(&rows.finished), ["early-done", "stopped", "late-done"]);
        assert_eq!(rows.fold_label(false).as_deref(), Some("Show 3 finished"));
        assert_eq!(rows.fold_label(true).as_deref(), Some("Show less"));

        let running_only = BackgroundRows::new(vec![timed("only", Running, 0, None)]);
        assert_eq!(running_only.fold_label(false), None);
    }

    #[test]
    fn the_head_counts_the_running_tasks_else_each_outcome() {
        let running = task(BackgroundTaskStatus::Running, BackgroundTaskKind::Agent);
        let stopped = task(BackgroundTaskStatus::Stopped, BackgroundTaskKind::Command);
        let done = task(BackgroundTaskStatus::Done, BackgroundTaskKind::Command);
        let failed = task(BackgroundTaskStatus::Failed, BackgroundTaskKind::Command);

        let head = BackgroundHead::new(&[running, stopped.clone(), done.clone()]);
        assert!(head.running);
        assert_eq!(
            (head.title, head.summary.as_str(), head.badge.as_str()),
            ("Running", "1 running", "1")
        );

        let head = BackgroundHead::new(std::slice::from_ref(&stopped));
        assert!(!head.running);
        assert_eq!(
            (head.title, head.summary.as_str(), head.badge.as_str()),
            ("Background", "1 stopped", "1")
        );

        let head = BackgroundHead::new(&[stopped, done.clone(), done, failed]);
        assert_eq!(head.summary, "2 done, 1 failed, 1 stopped");
        assert_eq!(head.badge, "4");
    }
}
