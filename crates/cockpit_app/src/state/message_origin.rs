//! What sent a user message in the user's place: a scheduled task's run, or Send later. The chat
//! says it on the time line under the message, the Messages block on the message's row.

use std::time::SystemTime;

use cockpit_protocol::{AgentId, MessageOrigin, SendTrigger, TaskId};
use jiff::civil::Date;

use super::app_state::AppState;
use super::drafts::Drafts;
use super::tasks::{self, TaskKey, TaskListing};
use crate::format;
use crate::machine::MachineId;

/// The time line of a message that something sent in the user's place, before its time:
/// "From Deps update", "Sent later, set at 08:40, when the limit resets".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginLine {
    /// A task's run: "From " then the task's name, which opens its page.
    Task { task: TaskId, name: String },
    /// Send later: "Sent later, set at 08:40", then the trigger when it was a plan window's reset.
    SendLater {
        /// When the user set it, inside the sentence: "at 08:40", "yesterday at 22:10". Empty
        /// when the moment does not read.
        set_at: String,
        trigger: Option<&'static str>,
    },
}

/// What a message of a plan window's reset says of its trigger.
const LIMIT_RESET_WORDS: &str = "when the limit resets";

impl OriginLine {
    /// The line of `origin`, with `today` for the time the user set a message to send later.
    pub fn new(origin: &MessageOrigin, today: Date) -> Self {
        match origin {
            MessageOrigin::Task { task, name } => Self::Task {
                task: *task,
                name: name.clone(),
            },
            MessageOrigin::SendLater { set_at, trigger } => Self::SendLater {
                set_at: format::moment_in_sentence(*set_at, today).unwrap_or_default(),
                trigger: match trigger {
                    SendTrigger::Time => None,
                    SendTrigger::LimitReset => Some(LIMIT_RESET_WORDS),
                },
            },
        }
    }

    /// The line before the task's name or Send later's trigger: "From", "Sent later, set at 08:40".
    pub fn lead(&self) -> String {
        match self {
            Self::Task { .. } => "From".to_owned(),
            Self::SendLater { set_at, .. } if set_at.is_empty() => "Sent later".to_owned(),
            Self::SendLater { set_at, .. } => format!("Sent later, set {set_at}"),
        }
    }

    /// The line as one text, before the message's time.
    pub fn text(&self) -> String {
        match self {
            Self::Task { name, .. } => format!("{} {name}", self.lead()),
            Self::SendLater {
                trigger: Some(trigger),
                ..
            } => format!("{}, {trigger}", self.lead()),
            Self::SendLater { trigger: None, .. } => self.lead(),
        }
    }

    /// The line's tooltip, with the moment the message went, when known: "Sent by the task Deps
    /// update".
    pub fn title(&self, sent: &str) -> String {
        match (self, sent.is_empty()) {
            (Self::Task { name, .. }, true) => format!("Sent by the task {name}"),
            (Self::Task { name, .. }, false) => format!("Sent by the task {name}\n{sent}"),
            (Self::SendLater { .. }, true) => self.text(),
            (Self::SendLater { .. }, false) => format!("{}\nSent {sent}", self.text()),
        }
    }
}

/// The Messages block's row, in place of "You": "From Deps update", "Sent later".
pub fn meta(origin: &MessageOrigin) -> String {
    match origin {
        MessageOrigin::Task { name, .. } => format!("From {name}"),
        MessageOrigin::SendLater { .. } => "Sent later".to_owned(),
    }
}

/// Opens the page of the task a message of `agent` came from, or says the task is gone. `name` is
/// `None` for the task of a run the app never saw listed. Returns whether a page opened.
pub fn open_task(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    task: TaskId,
    name: Option<&str>,
    now: SystemTime,
) -> bool {
    let key = TaskKey {
        machine: MachineId::of(agent),
        task,
    };
    if tasks::task(state, key).is_some() {
        tasks::open_task(state, drafts, key, now);
        return true;
    }
    let listed = state
        .machines
        .get(key.machine)
        .is_some_and(|known| matches!(known.tasks, TaskListing::Listed(_)));
    state.ui.report(match (listed, name) {
        (true, Some(name)) => format!("The task {name} no longer exists."),
        (true, None) => "The task of this run no longer exists.".to_owned(),
        (false, Some(name)) => {
            format!("The tasks of this machine are not loaded yet: try again to open {name}.")
        }
        (false, None) => "The tasks of this machine are not loaded yet: try again.".to_owned(),
    });
    false
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_protocol::{AgentStatus, Timestamp};

    use super::*;
    use crate::state::fixtures::{MACHINE, state_with, summary};
    use crate::state::pages::{PageKey, TaskTab};

    fn today() -> Date {
        Date::new(2026, 12, 16).unwrap()
    }

    #[test]
    fn a_task_message_names_its_task_and_a_sent_later_one_when_it_was_set() {
        let set_at = Timestamp::from_unix_millis(1_797_410_400_000);
        let from_task = MessageOrigin::Task {
            task: TaskId::new(3),
            name: "Deps update".to_owned(),
        };
        let task = OriginLine::new(&from_task, today());
        let reset = OriginLine::new(
            &MessageOrigin::SendLater {
                set_at,
                trigger: SendTrigger::LimitReset,
            },
            today(),
        );
        let sent_later = MessageOrigin::SendLater {
            set_at,
            trigger: SendTrigger::Time,
        };
        let picked = OriginLine::new(&sent_later, today());
        let set = format::moment_in_sentence(set_at, today()).unwrap();

        assert_eq!(task.text(), "From Deps update");
        assert_eq!(meta(&from_task), "From Deps update");
        assert_eq!(
            task.title("Wednesday 16 Dec 2026, 09:09:00"),
            "Sent by the task Deps update\nWednesday 16 Dec 2026, 09:09:00"
        );
        assert_eq!(
            reset.text(),
            format!("Sent later, set {set}, when the limit resets")
        );
        assert_eq!(picked.text(), format!("Sent later, set {set}"));
        assert_eq!(meta(&sent_later), "Sent later");
        assert_eq!(
            [task.title(""), picked.title("")],
            ["Sent by the task Deps update".to_owned(), picked.text()],
            "a message without its time has no line for it"
        );
    }

    /// The day a message was set to send later reads inside the line's sentence.
    #[test]
    fn a_message_set_yesterday_says_so_in_lower_case() {
        let set_at = Timestamp::from_unix_millis(1_797_410_400_000);
        let next_day = set_at.to_system_time().unwrap() + Duration::from_secs(86_400);
        let origin = MessageOrigin::SendLater {
            set_at,
            trigger: SendTrigger::Time,
        };

        let line = OriginLine::new(&origin, format::local_day(next_day));

        assert!(
            line.text().starts_with("Sent later, set yesterday at "),
            "{}",
            line.text()
        );
    }

    #[test]
    fn a_task_that_is_gone_says_so_and_opens_nothing() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        tasks::changed(&mut state, MACHINE, Vec::new());
        let mut drafts = Drafts::default();
        let agent = AgentId::new(1);

        let opened = open_task(
            &mut state,
            &mut drafts,
            agent,
            TaskId::new(3),
            Some("Deps update"),
            SystemTime::UNIX_EPOCH,
        );

        assert!(!opened);
        assert!(
            !state
                .ui
                .pages
                .contains(&PageKey::Task(TaskTab::Saved(TaskKey {
                    machine: MACHINE,
                    task: TaskId::new(3),
                })))
        );
        assert_eq!(
            state.ui.errors.last().map(|note| note.text.as_str()),
            Some("The task Deps update no longer exists.")
        );
    }
}
