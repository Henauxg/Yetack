//! The messages Claude has not read yet, as the agent's page draws them: the rows above the
//! composer, and the messages on their way at the end of the chat.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::state::sending::{SendingId, SendingPlace};
use cockpit_app::state::waiting_messages::{self, HeldBy, WaitingWords};
use cockpit_app::state::{AppState, send_later};
use cockpit_protocol::{AgentId, PromptId, ScheduledPromptId, WaitingState};

/// How many rows that left stay listed, each to fold away in its place.
const LEFT_ROWS: usize = 8;

/// Names a message above the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingKey {
    /// On its way to the daemon.
    Sending(SendingId),
    /// The daemon or Claude has it.
    Waiting(PromptId),
    /// The daemon sends it at its time.
    Scheduled(ScheduledPromptId),
}

/// The color of a row's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Claude reads it soon.
    Soon,
    /// It waits for its time, or for the turn's end.
    Later,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingRow {
    pub key: WaitingKey,
    pub tone: Tone,
    /// "After this turn", or "Sent · waits for Bash".
    pub label: String,
    pub text: String,
    /// "+1 image".
    pub images: Option<String>,
    /// The name of the button that sends it now.
    pub send_now: Option<&'static str>,
    /// It can come back to the composer, which shows no image yet: a message with some stays.
    pub edits: bool,
    pub cancels: bool,
    /// A button's request is on its way.
    pub busy: bool,
}

/// The rows above `agent`'s composer: what waits, what is on its way there, then what the daemon
/// sends later.
pub fn rows(state: &AppState, agent: AgentId, now: SystemTime) -> Vec<WaitingRow> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let hold = entry.message_hold();
    let waiting = entry.waiting_prompts().iter().map(|prompt| {
        let words = WaitingWords::of(prompt.state, hold.as_ref());
        let held_by = HeldBy::of(prompt.state, hold.as_ref());
        let queued = prompt.state == WaitingState::Queued;
        let pending = send_later::Pending::Queued {
            agent,
            prompt: prompt.id,
        };
        WaitingRow {
            key: WaitingKey::Waiting(prompt.id),
            tone: if queued { Tone::Later } else { Tone::Soon },
            label: format!(
                "{}{}",
                words.label,
                held_by.map(|held| held.name).unwrap_or_default()
            ),
            text: prompt.text.clone(),
            images: waiting_messages::images_count(prompt.image_count),
            send_now: waiting_messages::can_send_now(prompt).then_some(waiting_messages::SEND_NOW),
            edits: false,
            cancels: queued,
            busy: send_later::is_pending(state, pending),
        }
    });
    let sending = entry
        .sending
        .in_place(SendingPlace::Waiting)
        .map(|prompt| WaitingRow {
            key: WaitingKey::Sending(prompt.id),
            tone: Tone::Later,
            label: waiting_messages::SENDING.to_owned(),
            text: prompt.text.clone(),
            images: waiting_messages::images_count(
                u32::try_from(prompt.images.len()).unwrap_or(u32::MAX),
            ),
            send_now: None,
            edits: false,
            cancels: false,
            busy: false,
        });
    let scheduled = entry.scheduled_prompts().iter().map(|prompt| {
        let failed = prompt.failed.is_some();
        let pending = send_later::Pending::Scheduled {
            agent,
            prompt: prompt.id,
        };
        WaitingRow {
            key: WaitingKey::Scheduled(prompt.id),
            tone: if failed { Tone::Failed } else { Tone::Later },
            label: send_later::row_label(prompt, now),
            text: prompt.text.clone(),
            images: waiting_messages::images_count(prompt.image_count),
            send_now: Some(if failed {
                waiting_messages::RETRY
            } else {
                waiting_messages::SEND_NOW
            }),
            edits: prompt.image_count == 0,
            cancels: true,
            busy: send_later::is_pending(state, pending),
        }
    });
    waiting.chain(sending).chain(scheduled).collect()
}

/// A row to draw. One that left has no row, and folds away in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub key: WaitingKey,
    pub row: Option<WaitingRow>,
    /// It takes the place of the row of the same message on its way, and shows at once.
    pub instant: bool,
}

/// The slots of `rows`, with those `drawn` before that left, in their places.
pub fn slots(drawn: &[Slot], rows: Vec<WaitingRow>) -> Vec<Slot> {
    let gone = |slot: &Slot| rows.iter().all(|row| row.key != slot.key);
    let mut left: Vec<&Slot> = drawn.iter().filter(|slot| gone(slot)).collect();
    let mut slots: Vec<Slot> = Vec::with_capacity(rows.len() + left.len());
    for row in &rows {
        let is_new = drawn.iter().all(|slot| slot.key != row.key);
        let on_its_way = left.iter().position(|slot| {
            matches!(slot.key, WaitingKey::Sending(_))
                && slot.row.as_ref().is_some_and(|sent| sent.text == row.text)
        });
        let instant = match on_its_way {
            Some(at) if is_new && matches!(row.key, WaitingKey::Waiting(_)) => {
                left.remove(at);
                true
            }
            _ => false,
        };
        slots.push(Slot {
            key: row.key,
            row: Some(row.clone()),
            instant,
        });
    }
    left.drain(..left.len().saturating_sub(LEFT_ROWS));
    let kept = drawn
        .iter()
        .filter(|slot| !gone(slot) || left.iter().any(|leaving| leaving.key == slot.key));
    for (at, slot) in kept.enumerate() {
        if gone(slot) {
            slots.insert(
                at.min(slots.len()),
                Slot {
                    key: slot.key,
                    row: None,
                    instant: false,
                },
            );
        }
    }
    slots
}

/// A message on its way that starts a turn, which shows at the end of the chat until its echo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnItsWay {
    pub id: SendingId,
    pub text: String,
    /// "1 image" when the message holds some.
    pub images: Option<String>,
}

pub fn on_their_way(state: &AppState, agent: AgentId) -> Vec<OnItsWay> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    entry
        .sending
        .in_place(SendingPlace::Chat)
        .map(|prompt| OnItsWay {
            id: prompt.id,
            text: prompt.text.clone(),
            images: (!prompt.images.is_empty())
                .then(|| format::count(prompt.images.len(), "image", "images")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cockpit_app::state::fixtures::{state_with, summary};
    use cockpit_app::state::{Drafts, Loadable, actions};
    use cockpit_protocol::{
        AgentDetails, AgentStatus, PromptDelivery, ScheduledPrompt, SendTrigger, Timestamp,
        WaitingPrompt,
    };

    use super::*;

    const NOW: SystemTime = SystemTime::UNIX_EPOCH;

    fn keys(slots: &[Slot]) -> Vec<WaitingKey> {
        slots.iter().map(|slot| slot.key).collect()
    }

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn waiting(id: u32, text: &str, state: WaitingState) -> WaitingPrompt {
        WaitingPrompt {
            id: PromptId::new(id),
            text: text.to_owned(),
            image_count: 0,
            state,
            sent_at: None,
        }
    }

    fn state(status: AgentStatus, prompts: Vec<WaitingPrompt>) -> AppState {
        let mut state = state_with(vec![summary(1, status)]);
        state.agents.get_mut(&agent()).unwrap().details = Loadable::Loaded(AgentDetails {
            waiting_prompts: prompts,
            ..AgentDetails::default()
        });
        state
    }

    fn send(state: &mut AppState, text: &str) {
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).text = text.to_owned();
        let delivery = PromptDelivery::Queue;
        let sent = actions::send_prompt(state, &mut drafts, agent(), None, delivery);
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn a_message_for_after_the_turn_can_go_now_or_be_cancelled() {
        let state = state(
            AgentStatus::Working,
            vec![
                waiting(1, "Also cover the March night.", WaitingState::Sent),
                waiting(2, "Then update the changelog.", WaitingState::Queued),
                waiting(3, "/compact", WaitingState::Queued),
            ],
        );

        let rows = rows(&state, agent(), NOW);

        let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Sent · read at the next step",
                "After this turn",
                "After this turn"
            ]
        );
        let sends: Vec<bool> = rows.iter().map(|row| row.send_now.is_some()).collect();
        assert_eq!(sends, [false, true, false], "a command waits for the turn");
        let cancels: Vec<bool> = rows.iter().map(|row| row.cancels).collect();
        assert_eq!(cancels, [false, true, true], "Claude has the first one");
    }

    #[test]
    fn a_message_on_its_way_shows_above_the_composer_of_a_busy_agent_and_in_the_chat_of_an_idle_one()
     {
        let mut busy = state(AgentStatus::Working, Vec::new());
        let mut idle = state(AgentStatus::Idle, Vec::new());

        send(&mut busy, "Then update the changelog.");
        send(&mut idle, "Fix the tide offset.");

        let row = &rows(&busy, agent(), NOW)[0];
        assert_eq!((row.label.as_str(), row.cancels), ("Sending", false));
        assert!(on_their_way(&busy, agent()).is_empty());
        assert!(rows(&idle, agent(), NOW).is_empty());
        assert_eq!(on_their_way(&idle, agent())[0].text, "Fix the tide offset.");
    }

    #[test]
    fn a_row_that_left_folds_away_in_its_place() {
        let prompts = [1, 2, 3].map(|id| waiting(id, "A message", WaitingState::Queued));
        let before = rows(&state(AgentStatus::Working, prompts.to_vec()), agent(), NOW);
        let drawn = slots(&[], before.clone());
        let mut after = before;
        after.remove(1);

        let shown = slots(&drawn, after);

        assert_eq!(keys(&shown), keys(&drawn));
        let kept: Vec<bool> = shown.iter().map(|slot| slot.row.is_some()).collect();
        assert_eq!(kept, [true, false, true]);
    }

    #[test]
    fn only_the_last_rows_that_left_stay_listed() {
        let prompts = (1..=20).map(|id| waiting(id, "A message", WaitingState::Queued));
        let mut listed = rows(
            &state(AgentStatus::Working, prompts.collect()),
            agent(),
            NOW,
        );
        let drawn = slots(&[], listed.clone());
        let last = listed.split_off(19);

        let shown = slots(&drawn, last.clone());
        let emptied = slots(&drawn, Vec::new());

        assert_eq!(shown.len(), LEFT_ROWS + 1);
        assert_eq!(
            keys(&shown),
            keys(&drawn[11..]),
            "the one that stays is last"
        );
        assert_eq!(keys(&emptied), keys(&drawn[12..]));
    }

    #[test]
    fn a_message_that_arrived_takes_the_place_of_its_row_on_its_way() {
        let mut busy = state(AgentStatus::Working, Vec::new());
        send(&mut busy, "Then update the changelog.");
        let sending = slots(&[], rows(&busy, agent(), NOW));
        let arrived = state(
            AgentStatus::Working,
            vec![waiting(
                1,
                "Then update the changelog.",
                WaitingState::Queued,
            )],
        );
        let other = state(
            AgentStatus::Working,
            vec![waiting(1, "Another message.", WaitingState::Queued)],
        );

        let swapped = slots(&sending, rows(&arrived, agent(), NOW));
        let beside = slots(&sending, rows(&other, agent(), NOW));

        assert_eq!(swapped.len(), 1);
        assert!(swapped[0].instant);
        assert_eq!(beside.len(), 2, "the one on its way folds away");
        assert!(beside.iter().all(|slot| !slot.instant));
    }

    #[test]
    fn a_scheduled_message_that_failed_says_why_and_offers_to_try_again() {
        let mut state = state(AgentStatus::Idle, Vec::new());
        let entry = state.agents.get_mut(&agent()).unwrap();
        let at = Timestamp::from_system_time(NOW + Duration::from_secs(3600)).unwrap();
        let scheduled = |id, image_count, failed: Option<&str>| ScheduledPrompt {
            id: ScheduledPromptId::new(id),
            text: "Check the tide tables.".to_owned(),
            image_count,
            at,
            trigger: SendTrigger::Time,
            created_at: at,
            failed: failed.map(str::to_owned),
            task: None,
        };
        entry.details = Loadable::Loaded(AgentDetails {
            scheduled_prompts: vec![
                scheduled(1, 0, None),
                scheduled(2, 2, Some("claude did not start")),
            ],
            ..AgentDetails::default()
        });

        let rows = rows(&state, agent(), NOW);

        let tones: Vec<Tone> = rows.iter().map(|row| row.tone).collect();
        assert_eq!(tones, [Tone::Later, Tone::Failed]);
        let names: Vec<Option<&str>> = rows.iter().map(|row| row.send_now).collect();
        assert_eq!(names, [Some("Send now"), Some("Retry")]);
        assert!(rows[1].label.contains("claude did not start"));
        let edits: Vec<bool> = rows.iter().map(|row| row.edits).collect();
        assert_eq!(edits, [true, false], "the composer shows no image yet");
    }
}
