//! What the floating blocks show, whatever the harness: the task list's progress, background
//! work, changed files, MCP call counts and slash commands.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use cockpit_protocol::{
    BackgroundTask, BackgroundTaskStatus, ChangedFile, CommandChanges, CommandKind, McpServer,
    SlashCommand, TaskListItem, TaskProgress, TaskStatus,
};

use crate::transcript::tools::{ChangedLines, McpToolId};

/// Finished background tasks kept in the block; older ones go.
const KEPT_FINISHED_TASKS: usize = 20;

/// "3/5", or `None` without a task list.
pub(crate) fn task_progress(tasks: &[TaskListItem]) -> Option<TaskProgress> {
    if tasks.is_empty() {
        return None;
    }
    let done = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Completed)
        .count();
    Some(TaskProgress {
        done: u16::try_from(done).unwrap_or(u16::MAX),
        total: u16::try_from(tasks.len()).unwrap_or(u16::MAX),
    })
}

/// What the agent does now, from the task in progress.
pub(crate) fn task_in_progress(tasks: &[TaskListItem]) -> Option<String> {
    tasks
        .iter()
        .find(|task| task.status == TaskStatus::InProgress)
        .map(|task| task.active_form.clone())
}

/// Keeps the running tasks and the latest finished ones.
pub(crate) fn prune_background_tasks(tasks: &mut Vec<BackgroundTask>) {
    let finished = tasks
        .iter()
        .filter(|task| task.status != BackgroundTaskStatus::Running)
        .count();
    let mut excess = finished.saturating_sub(KEPT_FINISHED_TASKS);
    tasks.retain(|task| {
        if excess > 0 && task.status != BackgroundTaskStatus::Running {
            excess -= 1;
            return false;
        }
        true
    });
}

pub(crate) fn add_changed_file(files: &mut Vec<ChangedFile>, path: &Path, lines: ChangedLines) {
    match files.iter_mut().find(|file| file.path == path) {
        Some(file) => {
            file.lines_added = file.lines_added.saturating_add(lines.added);
            file.lines_removed = file.lines_removed.saturating_add(lines.removed);
        }
        None => files.push(ChangedFile {
            path: path.to_owned(),
            lines_added: lines.added,
            lines_removed: lines.removed,
        }),
    }
}

/// Updates each tool's call count.
pub(crate) fn count_mcp_calls(servers: &mut [McpServer], calls: &HashMap<McpToolId, u32>) {
    for server in servers {
        for tool in &mut server.tools {
            tool.calls = call_count(calls, &server.name, &tool.name);
        }
    }
}

pub(crate) fn call_count(calls: &HashMap<McpToolId, u32>, server: &str, tool: &str) -> u32 {
    let id = McpToolId {
        server: server.to_owned(),
        tool: tool.to_owned(),
    };
    calls.get(&id).copied().unwrap_or(0)
}

/// The names `after` has and `before` lacks, and the other way round.
pub(crate) fn command_changes(before: &[SlashCommand], after: &[SlashCommand]) -> CommandChanges {
    fn names(commands: &[SlashCommand]) -> BTreeSet<&str> {
        commands
            .iter()
            .map(|command| command.name.as_str())
            .collect()
    }
    let before = names(before);
    let after = names(after);
    CommandChanges {
        added: after
            .difference(&before)
            .map(|&name| name.to_owned())
            .collect(),
        removed: before
            .difference(&after)
            .map(|&name| name.to_owned())
            .collect(),
    }
}

/// From `system/init`, which names the commands without describing them.
pub(crate) fn commands_from_names(
    names: &[String],
    skills: &BTreeSet<String>,
) -> Vec<SlashCommand> {
    names
        .iter()
        .map(|name| SlashCommand {
            name: name.clone(),
            description: String::new(),
            kind: command_kind(name, skills),
        })
        .collect()
}

pub(crate) fn mark_skills(commands: &mut [SlashCommand], skills: &BTreeSet<String>) {
    for command in commands {
        command.kind = command_kind(&command.name, skills);
    }
}

pub(crate) fn command_kind(name: &str, skills: &BTreeSet<String>) -> CommandKind {
    if skills.contains(name) {
        CommandKind::Skill
    } else {
        CommandKind::Command
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{BackgroundTaskId, BackgroundTaskKind, Timestamp};

    use super::*;

    fn finished_task(id: u32) -> BackgroundTask {
        BackgroundTask {
            id: BackgroundTaskId::new(format!("task-{id}")),
            kind: BackgroundTaskKind::Command,
            description: String::new(),
            status: BackgroundTaskStatus::Done,
            started_at: Timestamp::from_unix_millis(0),
            ended_at: Some(Timestamp::from_unix_millis(1)),
            tool_calls: 0,
            call: None,
        }
    }

    #[test]
    fn pruning_keeps_running_tasks_and_the_latest_finished_ones() {
        let mut tasks: Vec<BackgroundTask> = (0..30).map(finished_task).collect();
        tasks[0].status = BackgroundTaskStatus::Running;

        prune_background_tasks(&mut tasks);

        assert_eq!(tasks.len(), KEPT_FINISHED_TASKS + 1);
        assert_eq!(tasks[0].status, BackgroundTaskStatus::Running);
        assert_eq!(tasks.last().unwrap().id.as_str(), "task-29");
    }
}
