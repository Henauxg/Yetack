//! The work of the MCP sign-ins outside the state: a loop moves them on, opens their pages in the
//! browser and starts the listeners for agents on other machines (see `state/mcp_sign_in.rs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cockpit_app::state::mcp_sign_in::{self, Effects, Listen};
use cockpit_app::state::{AppState, Outgoing};
use dioxus::dioxus_core::spawn_forever;
use dioxus::prelude::*;

use crate::{link, sign_in_listener};

/// How often the loop looks at the sign-ins.
const STEP: Duration = Duration::from_millis(250);
/// How often a listener checks that its sign-in still waits.
const LISTENER_CHECK: Duration = Duration::from_secs(1);

/// Whether the loop runs: one loop serves every sign-in.
static DRIVING: AtomicBool = AtomicBool::new(false);

/// Runs the loop until no sign-in runs, unless it runs already. Call it after a sign-in starts.
/// `send` takes a request to its machine, as `change`'s does. `open_url` opens a sign-in page in
/// the browser, and reports its own failure. `device` names what the app runs on, as "this
/// computer", in the reason of a listener that could not start.
pub fn drive_sign_ins<S, O>(state: Signal<AppState>, send: S, device: &'static str, open_url: O)
where
    S: FnMut(Outgoing) + Clone + 'static,
    O: Fn(String) + 'static,
{
    if DRIVING.swap(true, Ordering::SeqCst) {
        return;
    }
    spawn_forever(async move {
        loop {
            tokio::time::sleep(STEP).await;
            let now = Instant::now();
            let (running, due) = {
                let state = state.read();
                (
                    mcp_sign_in::any_running(&state),
                    mcp_sign_in::is_due(&state, now),
                )
            };
            if !running {
                DRIVING.store(false, Ordering::SeqCst);
                // A sign-in that started meanwhile found the loop still running.
                let started = mcp_sign_in::any_running(&state.read());
                if started && !DRIVING.swap(true, Ordering::SeqCst) {
                    continue;
                }
                return;
            }
            if due {
                let mut effects = Effects::default();
                let ticked = |state: &mut AppState| {
                    let (requests, found) = mcp_sign_in::tick(state, now);
                    effects = found;
                    requests
                };
                link::change(state, ticked, send.clone());
                for url in effects.open {
                    open_url(url);
                }
                for listen in effects.listen {
                    spawn_forever(listen_for_callback(state, send.clone(), device, listen));
                }
            }
        }
    });
}

/// Listens until the browser comes back, or until the sign-in stops waiting for it.
async fn listen_for_callback<S>(
    state: Signal<AppState>,
    send: S,
    device: &'static str,
    listen: Listen,
) where
    S: FnMut(Outgoing) + Clone + 'static,
{
    let Listen {
        agent,
        server,
        port,
        since,
        state: expected,
    } = listen;
    let failed = |reason: String| {
        let failure = |state: &mut AppState| {
            mcp_sign_in::listen_failed(state, agent, &server, since, reason);
            Vec::new()
        };
        link::change(state, failure, send.clone());
    };
    let listener = match sign_in_listener::bind(port).await {
        Ok(listener) => listener,
        Err(error) => {
            failed(format!(
                "The app cannot listen on port {port} of {device}: {error}."
            ));
            return;
        }
    };
    let callback = sign_in_listener::next_callback(&listener, port, expected.as_deref());
    tokio::pin!(callback);
    loop {
        tokio::select! {
            result = &mut callback => {
                match result {
                    Ok(url) => {
                        let received = |state: &mut AppState| {
                            mcp_sign_in::received(state, agent, &server, since, url)
                        };
                        link::change(state, received, send.clone());
                    }
                    Err(error) => failed(format!("The app stopped listening on port {port}: {error}.")),
                }
                return;
            }
            () = tokio::time::sleep(LISTENER_CHECK) => {
                let waiting = mcp_sign_in::still_listening(&state.read(), agent, &server, since);
                if !waiting {
                    return;
                }
            }
        }
    }
}
