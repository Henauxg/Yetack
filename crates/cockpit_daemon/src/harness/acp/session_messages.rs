//! The messages a session got from another one, such as the work a subagent is given or what it
//! reports. The agent tells each one piece by piece, and maybe who it is for last.

use acp_protocol::{MessageId, SessionId, SessionMessage as ToldMessage, SessionMessageChunk};
use cockpit_protocol::{ItemId, NoticeKind};

use crate::harness::acp::notices::{self, Notice};
use crate::harness::acp::recent::Recent;
use crate::harness::acp::told_text::ToldText;
use crate::transcript::AgentView;
use crate::transcript::tools::one_line;

#[derive(Debug, Default)]
struct Message {
    to: Option<SessionId>,
    text: ToldText,
    item: Option<ItemId>,
}

#[derive(Debug, Default)]
pub(super) struct SessionMessages(Recent<MessageId, Message>);

impl SessionMessages {
    /// Reads what `session` tells of a message, whose items run under `parent`.
    pub(super) fn told(
        &mut self,
        view: &mut AgentView,
        session: &SessionId,
        parent: Option<ItemId>,
        told: ToldMessage,
    ) {
        self.0.change(told.id, |message| {
            told.to.apply(&mut message.to);
            message.text.apply(told.content);
            message.show(view, session, parent);
        });
    }

    pub(super) fn piece_told(
        &mut self,
        view: &mut AgentView,
        session: &SessionId,
        parent: Option<ItemId>,
        piece: SessionMessageChunk,
    ) {
        self.0.change(piece.message_id, |message| {
            message.text.add(piece.content);
            message.show(view, session, parent);
        });
    }
}

impl Message {
    /// Both sessions tell the message: it shows in the one that gets it.
    fn show(&mut self, view: &mut AgentView, session: &SessionId, parent: Option<ItemId>) {
        if self.to.as_ref() != Some(session) {
            return;
        }
        let Some(detail) = self.text.shown() else {
            return;
        };
        let notice = Notice {
            text: one_line(self.text.as_str()),
            detail: Some(detail),
            kind: NoticeKind::Message,
        };
        notices::put(view, &mut self.item, parent, notice);
    }
}
