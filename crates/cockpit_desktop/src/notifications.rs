//! Desktop notifications: at most one per agent, and a click on one opens its agent. On Linux
//! they go through the freedesktop notification service, on Windows they are toasts.
//!
//! The toasts carry PowerShell's name and icon: Windows shows toasts only for an app the Start
//! menu registers, which the app is not, and notify-rust then borrows PowerShell's. A click
//! reaches the app only while the toast is on screen. Once the toast is in the notification
//! center, a click goes to PowerShell instead. notify-rust cannot withdraw a toast, so a "needs
//! you" toast stays until it times out, even after the agent is answered.

use std::collections::BTreeMap;

use cockpit_app::state::notification_ledger::{NotificationCommand, NotificationLedger};
use cockpit_app::state::{Alert, AppState};
use cockpit_protocol::AgentId;
use notify_rust::{Notification, NotificationResponse};
#[cfg(unix)]
use notify_rust::{Timeout, Urgency};
use tokio::sync::{mpsc, oneshot};

#[cfg(unix)]
use crate::APP_NAME;

/// The action a click on the notification's body triggers.
#[cfg(unix)]
const OPEN_ACTION: &str = "default";

/// How long a notification stays on screen, where the service honors it. GNOME does not, and
/// hides a normal notification after a few seconds. A critical one would stay until closed, and
/// pass Do Not Disturb: every notification is normal.
#[cfg(unix)]
const ON_SCREEN_MS: u32 = 10_000;

/// The notifications on screen. On Linux each runs as a task that waits on D-Bus, with no thread
/// of its own. On Windows each waits on a blocking thread while its toast is on screen.
pub struct Notifier {
    ledger: NotificationLedger,
    /// Ends the task of each agent's notification, which then closes it.
    closers: BTreeMap<AgentId, oneshot::Sender<()>>,
    opened: mpsc::UnboundedSender<AgentId>,
}

impl Notifier {
    /// A click on a notification sends its agent to `opened`.
    pub fn new(opened: mpsc::UnboundedSender<AgentId>) -> Self {
        Self {
            ledger: NotificationLedger::default(),
            closers: BTreeMap::new(),
            opened,
        }
    }

    /// Shows the alerts of an update, each in place of its agent's notification, and closes the
    /// notifications the state no longer calls for.
    pub fn update(&mut self, alerts: Vec<Alert>, state: &AppState) {
        for command in self.ledger.update(alerts, state) {
            match command {
                NotificationCommand::Show(alert) => {
                    let (close, closed) = oneshot::channel();
                    if let Some(previous) = self.closers.insert(alert.agent, close) {
                        // The previous notification may be gone already.
                        let _ = previous.send(());
                    }
                    tokio::spawn(present(alert, closed, self.opened.clone()));
                }
                NotificationCommand::Close(agent) => {
                    if let Some(close) = self.closers.remove(&agent) {
                        let _ = close.send(());
                    }
                }
            }
        }
    }
}

/// Shows the alert, and sends its agent to `opened` when the user clicks it. Waits until `close`
/// fires or is dropped, and then closes the notification. A service that expires a notification
/// may keep it in its list, which only that close takes it out of.
#[cfg(unix)]
async fn present(
    alert: Alert,
    mut close: oneshot::Receiver<()>,
    opened: mpsc::UnboundedSender<AgentId>,
) {
    let shown = Notification::new()
        .appname(APP_NAME)
        .urgency(Urgency::Normal)
        .timeout(Timeout::Milliseconds(ON_SCREEN_MS))
        .summary(&alert.title)
        .body(&escaped_body(&alert.body))
        .action(OPEN_ACTION, "Open")
        .show_async()
        .await;
    let handle = match shown {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!("cannot show a notification: {error}");
            return;
        }
    };
    let agent = alert.agent;
    let clicked = handle.wait_for_action_async(|response| {
        if *response == NotificationResponse::Default {
            // The window may have closed meanwhile.
            let _ = opened.send(agent);
        }
    });
    tokio::select! {
        () = clicked => {
            // Fires or fails: either way the notification closes.
            let _ = (&mut close).await;
        }
        _ = &mut close => {}
    }
    handle.close_async().await;
}

/// Shows the alert as a toast, and sends its agent to `opened` when the user clicks it while it
/// is on screen. Windows reports the click or the toast's end, so the thread waits no longer.
/// `close` cannot withdraw the toast.
#[cfg(windows)]
async fn present(
    alert: Alert,
    _close: oneshot::Receiver<()>,
    opened: mpsc::UnboundedSender<AgentId>,
) {
    let agent = alert.agent;
    let toast = tokio::task::spawn_blocking(move || {
        // A toast shows its text as it is: the agent's words cannot add markup.
        let handle = Notification::new()
            .summary(&alert.title)
            .body(&alert.body)
            .show()?;
        handle.wait_for_response(|response: &NotificationResponse| {
            if *response == NotificationResponse::Default {
                // The window may have closed meanwhile.
                let _ = opened.send(agent);
            }
        })
    });
    match toast.await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!("cannot show a notification: {error}"),
        Err(error) => tracing::warn!("the notification's thread failed: {error}"),
    }
}

/// The body as text in the notification markup, which most services read: the agent's own words
/// cannot add a link, an image or formatting.
#[cfg(unix)]
fn escaped_body(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_body_cannot_carry_markup() {
        assert_eq!(
            escaped_body("Running <a href=\"https://example.org\">cargo</a> 2>&1"),
            "Running &lt;a href=\"https://example.org\"&gt;cargo&lt;/a&gt; 2&gt;&amp;1"
        );
    }
}
