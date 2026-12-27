//! The transcript of a past session, built from its session file as a live agent's is built from
//! `claude`'s stdout.

use std::path::PathBuf;
use std::time::Duration;

use claude_protocol::OutputLine;
use cockpit_protocol::TranscriptItem;

use crate::harness::claude::Reader;
use crate::transcript::{AgentView, PastView};

pub(crate) struct PastTranscript {
    past: PastView,
    reader: Reader,
}

impl PastTranscript {
    /// `folder` is the session's, which tool summaries show paths relative to.
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            past: PastView::new(AgentView::new_for_session_file(folder)),
            reader: Reader::new(Duration::ZERO),
        }
    }

    /// Reads one line of the session file.
    pub(crate) fn add(&mut self, line: OutputLine) {
        self.reader.apply_session_line(&mut self.past.view, line);
        self.past.trim();
    }

    pub(crate) fn into_items(self) -> Vec<TranscriptItem> {
        self.past.into_items()
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ItemBody, ItemId, NoticeKind, Timestamp, ToolCallStatus, UserMessage};
    use serde_json::{Value, json};

    use crate::transcript::{LAST_PAST_ID, LEFT_OUT_NOTICE, MAX_PAST_ITEMS};

    use super::*;

    fn line(value: Value) -> OutputLine {
        value.to_string().parse().unwrap()
    }

    fn prompt(text: &str) -> OutputLine {
        line(json!({"type": "user", "message": {"role": "user", "content": text}}))
    }

    fn answer(text: &str) -> OutputLine {
        line(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}))
    }

    fn ids(items: &[TranscriptItem]) -> Vec<u32> {
        items.iter().map(|item| item.id.get()).collect()
    }

    #[test]
    fn prompts_answers_and_tool_calls_come_out_in_order_ending_at_the_last_past_id() {
        let mut past = PastTranscript::new(PathBuf::from("/srv/work/shop"));

        past.add(prompt("List the tests"));
        past.add(line(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls tests"}}
        ]}})));
        past.add(line(
            json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "cart.rs"}
        ]}, "toolUseResult": {"stdout": "cart.rs"}}),
        ));
        past.add(line(
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "text", "text": "[Request interrupted by user]"}
            ]}}),
        ));
        past.add(answer("One test file."));
        past.add(line(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t2", "name": "Bash", "input": {"command": "cargo test"}}
        ]}})));
        let items = past.into_items();

        assert_eq!(ids(&items), [1997, 1998, 1999, 2000, 2001]);
        let ItemBody::UserMessage(first) = &items[0].body else {
            panic!("expected the prompt first, got {items:?}");
        };
        assert_eq!(first.text, "List the tests");
        let ItemBody::ToolCall(listed) = &items[1].body else {
            panic!("expected a tool call");
        };
        assert_eq!(listed.output.as_deref(), Some("cart.rs"));
        assert_eq!(
            items[2].body,
            ItemBody::Notice {
                text: "Stopped".to_owned(),
                detail: None,
                kind: NoticeKind::Plain,
            }
        );
        assert_eq!(
            items[3].body,
            ItemBody::AssistantText {
                markdown: "One test file.".to_owned(),
                sent_at: None,
            }
        );
        let ItemBody::ToolCall(unfinished) = &items[4].body else {
            panic!("expected a tool call");
        };
        assert_eq!(
            unfinished.status,
            ToolCallStatus::Failed,
            "a call the file never answers did not finish"
        );
    }

    #[test]
    fn a_session_files_commands_read_as_typed_and_their_output_as_notices() {
        let mut past = PastTranscript::new(PathBuf::from("/srv/work/shop"));

        past.add(prompt(
            "<command-name>/effort</command-name>\n\
             <command-message>effort</command-message>\n<command-args>high</command-args>",
        ));
        past.add(line(json!({
            "type": "system", "subtype": "local_command",
            "content": "<local-command-stdout>Set effort level to high</local-command-stdout>"
        })));
        past.add(prompt(
            "<command-name>/model</command-name>\n<command-args>sonnet</command-args>",
        ));
        past.add(prompt(
            "<local-command-stdout>Set model to sonnet</local-command-stdout>",
        ));
        let items = past.into_items();

        let bodies: Vec<&ItemBody> = items.iter().map(|item| &item.body).collect();
        let user = |text: &str| {
            ItemBody::UserMessage(UserMessage {
                text: text.to_owned(),
                images: Vec::new(),
                sent_at: None,
                origin: None,
            })
        };
        let notice = |text: &str| ItemBody::Notice {
            text: text.to_owned(),
            detail: None,
            kind: NoticeKind::Plain,
        };
        assert_eq!(
            bodies,
            [
                &user("/effort high"),
                &notice("Set effort level to high"),
                &user("/model sonnet"),
                &notice("Set model to sonnet"),
            ]
        );
    }

    /// What Claude Code gives as the result of a run that handed back its report.
    const DELIVERED: &str = "This agent's report was delivered to you as a message.";

    fn agent_call() -> OutputLine {
        line(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Agent",
             "input": {"description": "Review the cart", "prompt": "Look"}}
        ]}}))
    }

    fn agent_result(text: &str, record: Value) -> OutputLine {
        line(
            json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": text}
        ]}, "toolUseResult": record}),
        )
    }

    /// A session whose subagent works in the background.
    fn past_with_background_subagent() -> PastTranscript {
        let mut past = PastTranscript::new(PathBuf::from("/srv/work/shop"));
        past.add(agent_call());
        past.add(agent_result(
            "Async agent launched successfully.",
            json!({"status": "async_launched", "agentId": "task-1"}),
        ));
        past
    }

    fn report_origin(report: &str) -> Value {
        json!({"kind": "peer", "senderTaskId": "task-1", "handbackReportText": report})
    }

    fn report_line(report: &str) -> OutputLine {
        let text = format!("<agent-message from=\"task-1\">\n  {report}\n</agent-message>");
        line(json!({
            "type": "user", "isSynthetic": true, "origin": report_origin(report),
            "message": {"role": "user", "content": text},
        }))
    }

    fn end_line() -> OutputLine {
        let text = format!(
            "<task-notification>\n<task-id>task-1</task-id>\n<tool-use-id>t1</tool-use-id>\n\
             <status>completed</status>\n<result>{DELIVERED}</result>\n</task-notification>"
        );
        line(json!({
            "type": "user", "origin": {"kind": "task-notification"},
            "message": {"role": "user", "content": text},
        }))
    }

    fn subagent_output(past: PastTranscript) -> Option<String> {
        past.into_items()
            .into_iter()
            .find_map(|item| match item.body {
                ItemBody::Subagent(call) => Some(call.output),
                _ => None,
            })
            .expect("the subagent's call")
    }

    #[test]
    fn a_background_subagents_result_is_its_latest_report() {
        let mut past = past_with_background_subagent();

        past.add(report_line("The total misses the tax."));
        past.add(end_line());
        past.add(report_line("The total is right now."));
        past.add(end_line());

        assert_eq!(
            subagent_output(past).as_deref(),
            Some("The total is right now.")
        );
    }

    #[test]
    fn a_report_that_came_in_the_middle_of_a_turn_is_the_subagents_result() {
        let mut past = past_with_background_subagent();

        past.add(line(json!({"type": "attachment", "attachment": {
            "type": "queued_command", "prompt": "<agent-message>…</agent-message>",
            "origin": report_origin("The total misses the tax."),
        }})));
        past.add(end_line());

        assert_eq!(
            subagent_output(past).as_deref(),
            Some("The total misses the tax.")
        );
    }

    #[test]
    fn a_foreground_subagents_result_is_its_report_also_after_a_later_run() {
        let mut past = PastTranscript::new(PathBuf::from("/srv/work/shop"));
        past.add(agent_call());

        past.add(agent_result(
            DELIVERED,
            json!({"status": "completed", "agentId": "task-1",
                   "handbackReport": {"text": "The total misses the tax."}}),
        ));
        let mut resumed = PastTranscript::new(PathBuf::from("/srv/work/shop"));
        resumed.add(agent_call());
        resumed.add(agent_result(
            DELIVERED,
            json!({"status": "completed", "agentId": "task-1",
                   "handbackReport": {"text": "The total misses the tax."}}),
        ));
        resumed.add(report_line("The total is right now."));

        assert_eq!(
            subagent_output(past).as_deref(),
            Some("The total misses the tax.")
        );
        assert_eq!(
            subagent_output(resumed).as_deref(),
            Some("The total is right now.")
        );
    }

    #[test]
    fn an_answer_takes_its_lines_time_and_none_without_one() {
        let mut past = PastTranscript::new(PathBuf::from("/srv/work/shop"));

        past.add(line(json!({
            "type": "assistant",
            "message": {"content": [{"type": "text", "text": "One test file."}]},
            "timestamp": "2030-01-01T10:00:00.000Z",
        })));
        past.add(answer("It passes."));
        let items = past.into_items();

        let times: Vec<Option<Timestamp>> = items
            .iter()
            .filter_map(|item| match item.body {
                ItemBody::AssistantText { sent_at, .. } => Some(sent_at),
                _ => None,
            })
            .collect();
        assert_eq!(
            times,
            [Some(Timestamp::from_unix_millis(1_893_492_000_000)), None]
        );
    }

    #[test]
    fn a_long_session_keeps_its_newest_items_under_a_notice() {
        let mut past = PastTranscript::new(PathBuf::from("/srv/work/shop"));

        for index in 0..(2 * MAX_PAST_ITEMS + 10) {
            past.add(answer(&format!("Answer {index}")));
        }
        let items = past.into_items();

        assert_eq!(items.len(), MAX_PAST_ITEMS + 1);
        assert_eq!(
            items[0],
            TranscriptItem {
                id: ItemId::new(1),
                parent: None,
                body: ItemBody::Notice {
                    text: LEFT_OUT_NOTICE.to_owned(),
                    detail: None,
                    kind: NoticeKind::Plain,
                },
            }
        );
        assert_eq!(items[1].id, ItemId::new(2));
        assert_eq!(
            items[1].body,
            ItemBody::AssistantText {
                markdown: "Answer 2010".to_owned(),
                sent_at: None,
            }
        );
        assert_eq!(
            items.last().map(|item| item.id),
            Some(ItemId::new(LAST_PAST_ID))
        );
    }
}
