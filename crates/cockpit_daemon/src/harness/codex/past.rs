//! The conversation of a thread that began before its agent, from the turns Codex keeps.

use std::path::PathBuf;

use cockpit_protocol::{ItemBody, Timestamp, TranscriptItem};
use codex_protocol::{ThreadId, TurnList};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::harness::codex::{Reader, wire};
use crate::transcript::{AgentView, MAX_PAST_ITEMS, PastView};

/// The daemon reads no more pages than this. The start of the agent waits for them.
const MAX_PAGES: usize = 40;

/// Codex's pages of a thread's turns, the last turn first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct PastTurns {
    pages: Vec<Value>,
    /// Codex has older turns.
    is_cut: bool,
}

impl PastTurns {
    /// Adds the page of the turns before those it has. Returns the cursor of the next page,
    /// `None` when there is none or the transcript would not show its turns.
    pub(crate) fn add(&mut self, page: Value) -> Option<String> {
        let next = wire::next_cursor(&page);
        self.pages.push(page);
        let is_full = self.pages.len() >= MAX_PAGES || self.items() >= MAX_PAST_ITEMS;
        self.is_cut = is_full && next.is_some();
        next.filter(|_| !is_full)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Goes without the turns before those it has.
    pub(crate) fn cut(&mut self) {
        self.is_cut = true;
    }

    fn items(&self) -> usize {
        let pages = self.pages.iter();
        let turns = pages.filter_map(|page| page.get("data")?.as_array());
        let items = turns
            .flatten()
            .filter_map(|turn| turn.get("items")?.as_array());
        items.map(Vec::len).sum()
    }

    /// The conversation as the transcript shows it. `folder` is the agent's, which tool summaries
    /// show paths relative to.
    pub(crate) fn into_items(self, thread: ThreadId, folder: PathBuf) -> Vec<TranscriptItem> {
        let mut past = PastView::new(AgentView::new_for_session_file(folder));
        let mut reader = Reader::of_thread(thread);
        let mut is_cut = self.is_cut;
        for page in self.pages.into_iter().rev() {
            let turns = match TurnList::try_from(page) {
                Ok(list) => list.turns,
                Err(error) => {
                    tracing::warn!(%error, "cannot read the turns of a codex thread");
                    is_cut = true;
                    continue;
                }
            };
            for turn in turns.into_iter().rev() {
                reader.read_past_turn(&mut past.view, turn);
                past.trim();
            }
        }
        if is_cut {
            past.note_left_out();
        }
        let mut items = past.into_items();
        items.iter_mut().for_each(forget_no_time);
        items
    }
}

/// Stands for a time Codex does not know, until the items are done.
pub(super) fn no_time() -> Timestamp {
    Timestamp::from_unix_millis(0)
}

fn forget_no_time(item: &mut TranscriptItem) {
    let time = match &mut item.body {
        ItemBody::UserMessage(message) => &mut message.sent_at,
        ItemBody::AssistantText { sent_at, .. } => sent_at,
        ItemBody::TurnEnd(end) => &mut end.ended_at,
        _ => return,
    };
    time.take_if(|time| *time == no_time());
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ToolCallStatus, TurnOutcome};
    use serde_json::json;

    use super::*;

    fn message(kind: &str, text: &str, at: u64) -> Value {
        match kind {
            "user" => json!({"type": "userMessage", "id": format!("item-{at}"), "clientId": null,
                "content": [{"type": "text", "text": text}], "completedAtMs": at}),
            _ => json!({"type": "agentMessage", "id": format!("item-{at}"), "text": text,
                "completedAtMs": at}),
        }
    }

    fn turn(id: &str, status: &str, items: &[Value]) -> Value {
        json!({"id": id, "status": status, "items": items, "error": null, "startedAt": 1_000,
            "completedAt": 1_009, "durationMs": 9_000})
    }

    fn page(turns: &[Value], next: Option<&str>) -> Value {
        json!({"data": turns, "nextCursor": next})
    }

    fn shown(past: PastTurns) -> Vec<TranscriptItem> {
        past.into_items(ThreadId::new("thread-1".to_owned()), "/srv/shop".into())
    }

    /// What was said, and how the turns and the calls ended.
    fn told(items: &[TranscriptItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match &item.body {
                ItemBody::UserMessage(message) => format!("> {}", message.text),
                ItemBody::AssistantText { markdown, .. } => markdown.clone(),
                ItemBody::ToolCall(call) | ItemBody::Subagent(call) => {
                    format!("{} {:?}", call.summary, call.status)
                }
                ItemBody::TurnEnd(end) => format!("{:?}", end.outcome),
                ItemBody::Notice { text, .. } => format!("! {text}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_turns_show_oldest_first_with_their_times() {
        let run = json!({"type": "commandExecution", "id": "item-3", "command": "cargo test",
            "commandActions": [], "cwd": "/srv/shop", "status": "completed", "exitCode": 0,
            "aggregatedOutput": "ok", "completedAtMs": 1_003_000});
        let mut past = PastTurns::default();
        let last = turn("turn-2", "completed", &[message("user", "Two", 2_000_000)]);
        let first = [
            message("user", "One", 1_001_000),
            run,
            message("agent", "Done.", 1_004_000),
        ];

        let next = past.add(page(&[last], Some("1")));
        let end = past.add(page(&[turn("turn-1", "completed", &first)], None));
        let items = shown(past);

        assert_eq!((next.as_deref(), end), (Some("1"), None));
        assert_eq!(
            told(&items),
            [
                "> One",
                "cargo test Done",
                "Done.",
                "Completed",
                "> Two",
                "Completed"
            ]
        );
        let ItemBody::UserMessage(prompt) = &items[0].body else {
            panic!("expected the prompt");
        };
        assert_eq!(prompt.sent_at, Some(Timestamp::from_unix_millis(1_001_000)));
        let ItemBody::TurnEnd(end) = &items[3].body else {
            panic!("expected the turn's end");
        };
        // Codex tells a turn's times in seconds.
        assert_eq!(end.ended_at, Some(Timestamp::from_unix_millis(1_009_000)));
        assert_eq!(end.duration.as_secs(), 9);
    }

    #[test]
    fn a_turn_cut_off_shows_as_stopped_and_an_unknown_time_as_none() {
        let run = json!({"type": "commandExecution", "id": "item-1", "command": "cargo test",
            "commandActions": [], "cwd": "/srv/shop", "status": "inProgress"});
        let prompt = json!({"type": "userMessage", "id": "item-0", "clientId": null,
            "content": [{"type": "text", "text": "One"}]});
        let strange = json!({"type": "hologram", "id": "item-2"});
        let mut past = PastTurns::default();
        past.add(page(
            &[json!({"id": "turn-1", "status": "inProgress", "items": [prompt, run, strange]})],
            None,
        ));

        let items = shown(past);

        assert_eq!(told(&items), ["> One", "cargo test Failed", "Stopped"]);
        for item in &items {
            match &item.body {
                ItemBody::UserMessage(message) => assert_eq!(message.sent_at, None),
                ItemBody::ToolCall(call) => assert_eq!(call.status, ToolCallStatus::Failed),
                ItemBody::TurnEnd(end) => {
                    assert_eq!((end.outcome, end.ended_at), (TurnOutcome::Stopped, None));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn a_long_conversation_is_read_as_far_as_it_shows() {
        let items: Vec<Value> = (0..1_500)
            .map(|at| message("agent", "Another step.", at))
            .collect();
        let mut past = PastTurns::default();

        let long = || page(&[turn("turn", "completed", &items)], Some("more"));
        let after_one = past.add(long());
        let after_two = past.add(long());
        let shown = shown(past);

        assert_eq!(after_one.as_deref(), Some("more"));
        assert_eq!(after_two, None);
        assert_eq!(shown.len(), MAX_PAST_ITEMS + 1);
        assert!(told(&shown)[0].starts_with("! Older messages"));

        let mut short = PastTurns::default();
        let pages = std::iter::from_fn(|| short.add(page(&[], Some("more")))).count();
        assert_eq!(pages, MAX_PAGES - 1, "the last page asks for no other");
    }
}
