//! A notice whose text the agent can still change.

use cockpit_protocol::{ItemBody, ItemId, NoticeKind};

use crate::transcript::AgentView;

pub(super) struct Notice {
    pub(super) text: String,
    pub(super) detail: Option<String>,
    pub(super) kind: NoticeKind,
}

/// Shows `notice` in `place` once it has one, else as a new item under `parent`.
pub(super) fn put(
    view: &mut AgentView,
    place: &mut Option<ItemId>,
    parent: Option<ItemId>,
    notice: Notice,
) {
    let body = ItemBody::Notice {
        text: notice.text,
        detail: notice.detail,
        kind: notice.kind,
    };
    let Some(shown) = *place else {
        *place = Some(view.push_item(parent, body));
        return;
    };
    let differs = view.item(shown).is_some_and(|item| item.body != body);
    if differs && let Some(item) = view.item_mut(shown) {
        item.body = body;
    }
}
