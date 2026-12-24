//! The items of a conversation that began before its agent, above the agent's own.

use std::collections::HashMap;

use cockpit_protocol::{ItemBody, ItemId, NoticeKind, TranscriptItem};

use crate::transcript::AgentView;

/// The most items a past session shows. The app keeps as many for an agent it does not show.
pub(crate) const MAX_PAST_ITEMS: usize = 2_000;
/// The id of a past session's newest item, whatever the number of items. An agent made from a
/// past session numbers its own items after it, so the two never share an id.
pub(crate) const LAST_PAST_ID: u32 = 2_001;
pub(crate) const LEFT_OUT_NOTICE: &str = "Older messages of this session are not shown";

/// A view that reads a past conversation, for its items alone.
#[derive(Debug)]
pub(crate) struct PastView {
    pub(crate) view: AgentView,
    left_out: bool,
}

impl PastView {
    pub(crate) fn new(view: AgentView) -> Self {
        Self {
            view,
            left_out: false,
        }
    }

    /// Drops the oldest items, in batches: the view holds at most twice the items it keeps.
    pub(crate) fn trim(&mut self) {
        if self.view.items().len() > 2 * MAX_PAST_ITEMS {
            self.view.keep_newest(MAX_PAST_ITEMS);
            self.left_out = true;
        }
    }

    /// The harness has older items than it gave.
    pub(crate) fn note_left_out(&mut self) {
        self.left_out = true;
    }

    /// The newest items, numbered to end at [`LAST_PAST_ID`], after a notice when older ones are
    /// left out. An item whose parent is left out shows at the top level.
    pub(crate) fn into_items(self) -> Vec<TranscriptItem> {
        let mut items = self.view.into_finished_items();
        let older = items.len().saturating_sub(MAX_PAST_ITEMS);
        let left_out = self.left_out || older > 0;
        items.drain(..older);
        let count = u32::try_from(items.len()).unwrap_or(LAST_PAST_ID);
        let first = LAST_PAST_ID.saturating_sub(count).saturating_add(1);
        let mut ids: HashMap<ItemId, ItemId> = HashMap::new();
        let mut numbered = Vec::with_capacity(items.len().saturating_add(1));
        if left_out {
            numbered.push(TranscriptItem {
                id: ItemId::new(first.saturating_sub(1)),
                parent: None,
                body: ItemBody::Notice {
                    text: LEFT_OUT_NOTICE.to_owned(),
                    detail: None,
                    kind: NoticeKind::Plain,
                },
            });
        }
        for (raw, item) in (first..).zip(items) {
            let id = ItemId::new(raw);
            ids.insert(item.id, id);
            numbered.push(TranscriptItem {
                id,
                parent: item.parent.and_then(|parent| ids.get(&parent).copied()),
                body: item.body,
            });
        }
        numbered
    }
}
