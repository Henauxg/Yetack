//! The agent's task list as the Tasks block shows it.

use cockpit_protocol::{TaskListItem, TaskStatus};

/// How many tasks of a list are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCount {
    pub done: usize,
    pub total: usize,
}

impl TaskCount {
    pub fn of(tasks: &[TaskListItem]) -> Self {
        let done = tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Completed)
            .count();
        Self {
            done,
            total: tasks.len(),
        }
    }

    /// "2 of 4".
    pub fn summary(self) -> String {
        format!("{} of {}", self.done, self.total)
    }

    pub fn percent(self) -> usize {
        self.done * 100 / self.total.max(1)
    }
}

/// A task's text: while Claude works on it, what it says it does.
pub fn text(task: &TaskListItem) -> &str {
    if task.status == TaskStatus::InProgress && !task.active_form.is_empty() {
        &task.active_form
    } else {
        &task.content
    }
}

/// The class of a task's row, and the word a screen reader says after its text.
pub fn class_and_word(status: TaskStatus) -> (&'static str, &'static str) {
    match status {
        TaskStatus::Completed => ("task done", "done"),
        TaskStatus::InProgress => ("task doing", "in progress"),
        TaskStatus::Pending => ("task todo", "not started"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(status: TaskStatus, active_form: &str) -> TaskListItem {
        TaskListItem {
            content: "Run the tests".to_owned(),
            status,
            active_form: active_form.to_owned(),
        }
    }

    #[test]
    fn a_list_counts_its_done_tasks() {
        let tasks = [
            task(TaskStatus::Completed, ""),
            task(TaskStatus::InProgress, ""),
            task(TaskStatus::Pending, ""),
        ];

        let count = TaskCount::of(&tasks);

        assert_eq!(count.summary(), "1 of 3");
        assert_eq!(count.percent(), 33);
        assert_eq!(TaskCount::of(&[]).percent(), 0);
    }

    #[test]
    fn a_task_under_way_says_what_claude_does() {
        assert_eq!(
            text(&task(TaskStatus::InProgress, "Running the tests")),
            "Running the tests"
        );
        assert_eq!(text(&task(TaskStatus::InProgress, "")), "Run the tests");
        assert_eq!(
            text(&task(TaskStatus::Completed, "Running the tests")),
            "Run the tests"
        );
    }
}
