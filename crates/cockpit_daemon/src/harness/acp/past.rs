use std::path::PathBuf;

use acp_protocol::{SessionId, SessionUpdate};
use cockpit_protocol::{ItemBody, Timestamp, TranscriptItem};

use crate::harness::acp::Reader;
use crate::transcript::{AgentView, PastView};

/// The conversation of a session as its program repeats it, before the session opens.
#[derive(Debug)]
pub(super) struct Past {
    past: PastView,
    reader: Reader,
}

impl Past {
    /// `folder` is the agent's, which tool summaries show paths relative to.
    pub(super) fn new(folder: PathBuf) -> Self {
        let mut view = AgentView::new_for_session_file(folder);
        // During a turn, a message shows as a whole.
        view.note_work(no_time());
        Self {
            past: PastView::new(view),
            reader: Reader::default(),
        }
    }

    pub(super) fn add(&mut self, session: &SessionId, update: SessionUpdate) {
        self.reader
            .repeated(&mut self.past.view, session, update, no_time());
        self.past.trim();
    }

    pub(super) fn into_items(mut self) -> Vec<TranscriptItem> {
        self.reader.process_ended(&mut self.past.view, no_time());
        let mut items = self.past.into_items();
        for item in &mut items {
            match &mut item.body {
                ItemBody::AssistantText { sent_at, .. } => *sent_at = None,
                ItemBody::UserMessage(message) => message.sent_at = None,
                _ => {}
            }
        }
        items
    }
}

/// The program does not tell when anything was said: this stands for it until the items are done.
fn no_time() -> Timestamp {
    Timestamp::from_unix_millis(0)
}
