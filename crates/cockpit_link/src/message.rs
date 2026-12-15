//! What a machine's task takes from the app.

use cockpit_app::state::Outgoing;

/// What a machine's task does for the app.
#[derive(Debug)]
pub enum ToLink {
    /// A request for the machine's daemon.
    Send(Box<Outgoing>),
    /// "Retry now": a machine that does not answer tries again at once.
    Retry,
    /// The notification levels changed: the notifications they no longer let through close.
    Notifications,
}

/// A message an app sends to a machine's task. `into_link` returns the part the link handles.
pub trait LinkMessage {
    /// What the link does with it, or `None` for what only the app does.
    fn into_link(self) -> Option<ToLink>;
}
