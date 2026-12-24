//! The demo's move on this computer, which plays while the other requests go on.

use cockpit_app::sample::relocation;
use cockpit_app::state::{self, AppState, Drafts, Outgoing, move_progress};
use cockpit_protocol::Request;
use dioxus::prelude::{ReadableExt, Signal, WritableExt};

/// Plays `agent.change_folder` on this computer as its daemon would.
pub async fn play_move(
    mut state: Signal<AppState>,
    mut drafts: Signal<Drafts>,
    mut outgoing: Outgoing,
) {
    let machine = outgoing.machine();
    let Outgoing {
        request, purpose, ..
    } = outgoing;
    let Request::AgentChangeFolder(params) = &request else {
        return;
    };
    let play = relocation::play_move(&state.peek(), params);
    for report in play.reports {
        move_progress::arrived(&mut state.write(), report.progress);
        tokio::time::sleep(report.lasts).await;
    }
    let mut state = state.write();
    if play.answer.is_ok() {
        super::apply(&mut state, machine, &request);
    }
    let method = request.method();
    state::apply_response(
        &mut state,
        &mut drafts.write(),
        method,
        purpose,
        play.answer,
        machine,
    );
}
