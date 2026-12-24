//! The Stop of a task Claude Code runs: a call's, or a background task's.

use std::time::Duration;

use cockpit_app::state::actions;
use cockpit_protocol::{AgentId, BackgroundTaskId};
use dioxus::prelude::*;

use crate::phone::Phone;

/// How long a Stop takes no other tap.
const STOP_REST: Duration = Duration::from_secs(3);

/// Whether a Stop was just tapped, and what its tap calls: it then takes no other tap for a moment.
pub fn use_rest() -> (bool, Callback<()>) {
    let mut asked = use_signal(|| false);
    let rest = use_callback(move |()| {
        asked.set(true);
        spawn(async move {
            tokio::time::sleep(STOP_REST).await;
            asked.set(false);
        });
    });
    (asked(), rest)
}

/// Whether the Stop was just tapped, and what stops a task. The task may go on, as when the daemon
/// refuses: the button then works again.
pub fn use_task_stop(agent: AgentId) -> (bool, Callback<BackgroundTaskId>) {
    let phone: Phone = use_context();
    let (asked, rest) = use_rest();
    let stop = use_callback(move |task: BackgroundTaskId| {
        rest.call(());
        phone.change(|_, _| actions::stop_task(agent, task));
    });
    (asked, stop)
}
