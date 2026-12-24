//! "Send later": the times the menu offers, how a scheduled message's time reads, and the
//! requests that schedule a message, send it now, edit it and cancel it. The daemon keeps the
//! message and sends it at its time, even with the app closed.

use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentId, AgentStatus, ItemBody, ItemId, PlanUsage, Prompt, PromptId, RateLimitStatus, Request,
    ScheduleParams, ScheduledPrompt, ScheduledPromptId, ScheduledPromptParams, SendTrigger,
    Timestamp, TurnOutcome, UsageWindow, WindowUsage,
};
use jiff::Span;
use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};

use super::app_state::{AgentEntry, AppState};
use super::drafts::{Draft, Drafts};
use super::requests::{Outgoing, Purpose};
use super::tasks::TaskKey;
use super::ui_state::Popover;
use super::{actions, profiles, quotes, sending};
use crate::format;
use crate::machine::MachineId;

/// The menu's name, on the composer's chevron, in the palette and on the chat's button.
pub const SEND_LATER: &str = "Send later";
/// What the chat's button sends once the usage limit resets.
pub const CONTINUE_TEXT: &str = "continue";
/// A prompt for a window's reset goes this long after it, when the window surely took it.
const AFTER_RESET: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
/// The morning choice is at this hour.
const MORNING_HOUR: i8 = 8;
/// The custom line's days: today, tomorrow, then the next five by name.
pub const PICKED_DAYS: u8 = 7;
/// The custom line's time suggests a round time, in steps of this many minutes.
const SUGGESTED_STEP_MINUTES: i32 = 30;
const MINUTES_PER_DAY: i32 = 24 * 60;

/// The menu's custom line: a day, a time, and why "Send at" refused them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SendLaterForm {
    /// Days after today, below [`PICKED_DAYS`].
    pub day: u8,
    /// As typed, such as "16:30".
    pub time: String,
    pub refusal: Option<String>,
}

/// A ready-made choice of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaterChoice {
    pub kind: ChoiceKind,
    /// When the daemon sends the message.
    pub at: Timestamp,
    /// The time the line shows on its right, such as "17:00" or "Tue 08:00".
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceKind {
    /// When `window` resets. `plan` names the profile's plan and its state, for a second line.
    LimitReset {
        window: UsageWindow,
        plan: String,
    },
    InAnHour,
    /// The next 08:00: today's before it, else tomorrow's.
    Morning {
        today: bool,
    },
}

impl LaterChoice {
    pub fn label(&self) -> String {
        match &self.kind {
            ChoiceKind::LimitReset { window, .. } => {
                format!("When the {} limit resets", window_word(*window))
            }
            ChoiceKind::InAnHour => "In 1 hour".to_owned(),
            ChoiceKind::Morning { today } => {
                let day = if *today { "Today" } else { "Tomorrow" };
                format!("{day} {MORNING_HOUR:02}:00")
            }
        }
    }

    pub fn trigger(&self) -> SendTrigger {
        match self.kind {
            ChoiceKind::LimitReset { .. } => SendTrigger::LimitReset,
            ChoiceKind::InAnHour | ChoiceKind::Morning { .. } => SendTrigger::Time,
        }
    }
}

/// The agent stopped at its plan's limit: the chat offers to go on once the window resets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitStop {
    /// The end of the turn that failed, which the buttons go under.
    pub turn_end: ItemId,
    pub window: UsageWindow,
    /// When the window resets, which the button shows.
    pub resets_at: Timestamp,
    /// When the message goes: a moment after the reset.
    pub at: Timestamp,
}

/// Why the custom line refused its day and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CustomRefusal {
    NotATime,
    Passed,
}

impl CustomRefusal {
    fn message(self, typed: &str) -> String {
        match self {
            Self::NotATime => format::CLOCK_REFUSAL.to_owned(),
            Self::Passed => format!(
                "{} has passed today: pick a later time or another day.",
                typed.trim()
            ),
        }
    }
}

/// "5-hour" or "weekly", as the menu names a window.
fn window_word(window: UsageWindow) -> &'static str {
    match window {
        UsageWindow::FiveHour => "5-hour",
        UsageWindow::SevenDay
        | UsageWindow::SevenDayOpus
        | UsageWindow::SevenDaySonnet
        | UsageWindow::Overage => "weekly",
    }
}

/// When a window resets, if it is later than `now`.
fn future_reset(window: &WindowUsage, now: SystemTime) -> Option<Timestamp> {
    window
        .resets_at
        .filter(|reset| reset.to_system_time().is_some_and(|reset| reset > now))
}

/// The windows a message can wait for: the plan's own, with a reset to come. Overage is extra
/// usage, which no reset gives back.
fn waitable_windows(
    usage: &PlanUsage,
    now: SystemTime,
) -> impl Iterator<Item = (UsageWindow, &WindowUsage, Timestamp)> {
    usage
        .windows
        .iter()
        .filter(|(window, _)| **window != UsageWindow::Overage)
        .filter_map(move |(window, state)| Some((*window, state, future_reset(state, now)?)))
}

/// The window at its limit that resets last, since every window at its limit holds the agent
/// back until then.
fn window_at_limit(
    usage: &PlanUsage,
    now: SystemTime,
) -> Option<(UsageWindow, &WindowUsage, Timestamp)> {
    waitable_windows(usage, now)
        .filter(|(_, state, _)| state.status == RateLimitStatus::Rejected)
        .max_by_key(|(_, _, reset)| *reset)
}

/// The window whose reset the menu offers: the one at its limit, else the five-hour one, else
/// the one that resets first.
fn offered_window(
    usage: &PlanUsage,
    now: SystemTime,
) -> Option<(UsageWindow, &WindowUsage, Timestamp)> {
    window_at_limit(usage, now)
        .or_else(|| {
            waitable_windows(usage, now).find(|(window, _, _)| *window == UsageWindow::FiveHour)
        })
        .or_else(|| waitable_windows(usage, now).min_by_key(|(_, _, reset)| *reset))
}

/// "Personal's plan, 42% used now", the second line of the reset's choice.
fn plan_line(
    state: &AppState,
    entry: &AgentEntry,
    window: &WindowUsage,
    now: SystemTime,
) -> String {
    let machine = MachineId::of(entry.id());
    let plan = profiles::label(state, machine, entry.summary.profile).map_or_else(
        || "Your plan".to_owned(),
        |label| format!("{}'s plan", label.name),
    );
    if window.status == RateLimitStatus::Rejected {
        return format!("{plan}, at its limit");
    }
    match profiles::current_utilization(window, now) {
        Some(utilization) => format!("{plan}, {}% used now", format::percent(utilization)),
        None => plan,
    }
}

fn after_reset(reset: Timestamp) -> Timestamp {
    let after = u64::try_from(AFTER_RESET.as_millis()).unwrap_or(u64::MAX);
    Timestamp::from_unix_millis(reset.unix_millis().saturating_add(after))
}

/// The menu's ready-made choices for `agent`, soonest first. The reset's choice shows only for
/// a profile whose plan has a window with a reset to come.
pub fn choices(state: &AppState, agent: AgentId, now: SystemTime) -> Vec<LaterChoice> {
    let mut choices = Vec::new();
    if let Some(entry) = state.agents.get(&agent) {
        let machine = MachineId::of(agent);
        let usage = profiles::plan_usage(state, machine, entry.summary.profile);
        let offered = usage.and_then(|usage| offered_window(usage, now));
        if let Some((window, usage, reset)) = offered
            && let Some(time) = format::scheduled_time(reset, now)
        {
            choices.push(LaterChoice {
                kind: ChoiceKind::LimitReset {
                    window,
                    plan: plan_line(state, entry, usage, now),
                },
                at: after_reset(reset),
                time,
            });
        }
    }
    if let Some(at) = Timestamp::from_system_time(now + HOUR)
        && let Some(time) = format::scheduled_time(at, now)
    {
        choices.push(LaterChoice {
            kind: ChoiceKind::InAnHour,
            at,
            time,
        });
    }
    let morning = local_time(now).and_then(next_morning_on);
    if let Some((morning, today)) = morning
        && let Some(at) = timestamp_of(morning)
    {
        // The label names the time already.
        choices.push(LaterChoice {
            kind: ChoiceKind::Morning { today },
            at,
            time: String::new(),
        });
    }
    choices
}

/// This computer's time at `now`, or `None` past jiff's calendar.
fn local_time(now: SystemTime) -> Option<DateTime> {
    let now = jiff::Timestamp::try_from(now).ok()?;
    Some(TimeZone::system().to_datetime(now))
}

/// The moment of a time on this computer's clock. A time that a change of clock skips takes the
/// moment after the gap.
fn timestamp_of(local: DateTime) -> Option<Timestamp> {
    protocol_timestamp(TimeZone::system().to_timestamp(local).ok()?)
}

fn protocol_timestamp(moment: jiff::Timestamp) -> Option<Timestamp> {
    let millis = u64::try_from(moment.as_millisecond()).ok()?;
    Some(Timestamp::from_unix_millis(millis))
}

/// The next 08:00, and whether it is today's.
fn next_morning_on(now: DateTime) -> Option<(DateTime, bool)> {
    let today = now.date().at(MORNING_HOUR, 0, 0, 0);
    if now < today {
        return Some((today, true));
    }
    Some((now.date().tomorrow().ok()?.at(MORNING_HOUR, 0, 0, 0), false))
}

/// The custom line's days: "Today", "Tomorrow", then the next five weekdays by name.
pub fn day_labels(now: SystemTime) -> Vec<String> {
    local_time(now).map_or_else(Vec::new, |now| day_labels_on(now.date()))
}

fn day_labels_on(today: Date) -> Vec<String> {
    (0..PICKED_DAYS)
        .filter_map(|offset| match offset {
            0 => Some("Today".to_owned()),
            1 => Some("Tomorrow".to_owned()),
            _ => {
                let day = today.checked_add(Span::new().days(offset)).ok()?;
                Some(format::weekday(day))
            }
        })
        .collect()
}

fn custom_on(now: DateTime, day: u8, typed: &str) -> Result<DateTime, CustomRefusal> {
    let time = format::parse_clock(typed).ok_or(CustomRefusal::NotATime)?;
    let date = now
        .date()
        .checked_add(Span::new().days(day))
        .map_err(|_| CustomRefusal::NotATime)?;
    let at = date.to_datetime(time);
    if at <= now {
        return Err(CustomRefusal::Passed);
    }
    Ok(at)
}

/// The custom line's moment in `tz`. A time the clock shows twice, as it is set back, is its
/// first showing still to come.
fn custom_moment(
    tz: &TimeZone,
    now: jiff::Timestamp,
    day: u8,
    typed: &str,
) -> Result<jiff::Timestamp, CustomRefusal> {
    let at = tz.to_ambiguous_timestamp(custom_on(tz.to_datetime(now), day, typed)?);
    let moment = match at.offset() {
        AmbiguousOffset::Fold { .. } => match at.earlier() {
            Ok(earlier) if earlier > now => Ok(earlier),
            _ => at.later(),
        },
        AmbiguousOffset::Unambiguous { .. } | AmbiguousOffset::Gap { .. } => at.compatible(),
    };
    moment.map_err(|_| CustomRefusal::NotATime)
}

/// The custom line as the menu opens: the first round time an hour or more from now.
fn opened_form_on(now: DateTime) -> SendLaterForm {
    let later = now.checked_add(Span::new().hours(1)).unwrap_or(now);
    let partial = later.second() > 0 || later.subsec_nanosecond() > 0;
    let minutes = i32::from(later.hour()) * 60 + i32::from(later.minute()) + i32::from(partial);
    let rounded =
        (minutes + SUGGESTED_STEP_MINUTES - 1) / SUGGESTED_STEP_MINUTES * SUGGESTED_STEP_MINUTES;
    let days_later = (later.date() - now.date()).get_days() + rounded / MINUTES_PER_DAY;
    let rounded = rounded % MINUTES_PER_DAY;
    SendLaterForm {
        day: u8::try_from(days_later).unwrap_or(0).min(PICKED_DAYS - 1),
        time: format!("{:02}:{:02}", rounded / 60, rounded % 60),
        refusal: None,
    }
}

/// Opens the menu above the composer of `agent`, with the custom line's suggestion.
pub fn open(state: &mut AppState, agent: AgentId, now: SystemTime) {
    state.ui.send_later = local_time(now).map(opened_form_on).unwrap_or_default();
    state.ui.popover = Some(Popover::SendLater { agent });
}

/// The composer's chevron: opens the menu, or closes it.
pub fn toggle(state: &mut AppState, agent: AgentId, now: SystemTime) {
    if state.ui.popover == Some(Popover::SendLater { agent }) {
        state.ui.popover = None;
    } else {
        open(state, agent, now);
    }
}

pub fn pick_day(state: &mut AppState, day: u8) {
    state.ui.send_later.day = day.min(PICKED_DAYS - 1);
    state.ui.send_later.refusal = None;
}

pub fn type_time(state: &mut AppState, time: String) {
    state.ui.send_later.time = time;
    state.ui.send_later.refusal = None;
}

/// The custom line's moment, or its refusal under the line.
pub fn send_at_custom(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    now: SystemTime,
) -> Vec<Outgoing> {
    let form = &state.ui.send_later;
    let Ok(now) = jiff::Timestamp::try_from(now) else {
        return Vec::new();
    };
    let at = custom_moment(&TimeZone::system(), now, form.day, &form.time);
    match at.map(protocol_timestamp) {
        Ok(Some(at)) => schedule(state, drafts, agent, at, SendTrigger::Time),
        Ok(None) => Vec::new(),
        Err(refusal) => {
            state.ui.send_later.refusal = Some(refusal.message(&form.time));
            Vec::new()
        }
    }
}

/// Sends the composer's message at `at`, and empties the composer as a send does. A refusal
/// brings the message back.
pub fn schedule(
    state: &mut AppState,
    drafts: &mut Drafts,
    agent: AgentId,
    at: Timestamp,
    trigger: SendTrigger,
) -> Vec<Outgoing> {
    // A comment still being written goes with the message.
    if drafts
        .quote_editor
        .as_ref()
        .is_some_and(|editor| editor.agent == agent)
    {
        quotes::commit(drafts, state.prefs.chat.comments);
    }
    let draft = drafts.draft_mut(agent);
    if draft.is_empty() || is_pending(state, Pending::Schedule(agent)) {
        return Vec::new();
    }
    if let Err(note) = actions::check_images(&draft.images) {
        state.ui.report(note);
        return Vec::new();
    }
    let draft = std::mem::take(draft);
    drafts.draft_written(agent);
    state.ui.popover = None;
    state.ui.pending.insert(Pending::Schedule(agent));
    let prompt = Prompt {
        text: quotes::message(&draft.quotes, &draft.text),
        images: draft.images.clone(),
    };
    vec![Outgoing {
        request: schedule_request(agent, prompt, at, trigger),
        purpose: Purpose::Schedule { agent, draft },
        to: MachineId::of(agent),
    }]
}

fn schedule_request(
    agent: AgentId,
    prompt: Prompt,
    at: Timestamp,
    trigger: SendTrigger,
) -> Request {
    Request::AgentSchedulePrompt(ScheduleParams {
        agent,
        prompt,
        at,
        trigger,
    })
}

/// The chat's "Continue at": "continue" goes once the window resets.
pub fn continue_after_reset(
    state: &mut AppState,
    stop: &LimitStop,
    agent: AgentId,
) -> Vec<Outgoing> {
    let pending = Pending::Schedule(agent);
    if !state.ui.pending.insert(pending) {
        return Vec::new();
    }
    let prompt = Prompt {
        text: CONTINUE_TEXT.to_owned(),
        images: Vec::new(),
    };
    vec![Outgoing {
        request: schedule_request(agent, prompt, stop.at, SendTrigger::LimitReset),
        purpose: Purpose::Pending { pending },
        to: MachineId::of(agent),
    }]
}

/// A request whose button stays off until its answer, so that a second click sends nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pending {
    /// A pick of the menu, or the chat's "Continue at", for the agent.
    Schedule(AgentId),
    /// Send now, Edit, Retry or Cancel of a message to send later.
    Scheduled {
        agent: AgentId,
        prompt: ScheduledPromptId,
    },
    /// Send now or Cancel of a message that waits for the turn's end.
    Queued { agent: AgentId, prompt: PromptId },
    /// Run now, Pause, Resume or Delete of a scheduled task, in the "Scheduled" list.
    Task(TaskKey),
}

pub fn is_pending(state: &AppState, pending: Pending) -> bool {
    state.ui.pending.contains(&pending)
}

/// The answer came: the button takes clicks again.
pub fn answered(state: &mut AppState, pending: Pending) {
    state.ui.pending.remove(&pending);
}

/// What the app does with the answer to a request about a scheduled message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnAnswer {
    /// Only a failure shows.
    Report,
    /// The cancelled message comes back to the composer.
    ToComposer,
}

/// `request` about the scheduled `prompt`, unless one is on its way.
fn scheduled_request(
    state: &mut AppState,
    agent: AgentId,
    prompt: ScheduledPromptId,
    request: Request,
    on_answer: OnAnswer,
) -> Vec<Outgoing> {
    let pending = Pending::Scheduled { agent, prompt };
    if !state.ui.pending.insert(pending) {
        return Vec::new();
    }
    let purpose = match on_answer {
        OnAnswer::Report => Purpose::Pending { pending },
        OnAnswer::ToComposer => Purpose::EditScheduled { agent, prompt },
    };
    vec![Outgoing {
        request,
        purpose,
        to: MachineId::of(agent),
    }]
}

fn scheduled_params(agent: AgentId, prompt: ScheduledPromptId) -> ScheduledPromptParams {
    ScheduledPromptParams { agent, prompt }
}

/// Send now, and Retry of a message that could not go.
pub fn send_now(state: &mut AppState, agent: AgentId, prompt: ScheduledPromptId) -> Vec<Outgoing> {
    let request = Request::AgentSendScheduled(scheduled_params(agent, prompt));
    scheduled_request(state, agent, prompt, request, OnAnswer::Report)
}

pub fn cancel(state: &mut AppState, agent: AgentId, prompt: ScheduledPromptId) -> Vec<Outgoing> {
    let request = Request::AgentCancelScheduled(scheduled_params(agent, prompt));
    scheduled_request(state, agent, prompt, request, OnAnswer::Report)
}

/// Cancels the message, which then comes back to the composer.
pub fn edit(state: &mut AppState, agent: AgentId, prompt: ScheduledPromptId) -> Vec<Outgoing> {
    let request = Request::AgentCancelScheduled(scheduled_params(agent, prompt));
    scheduled_request(state, agent, prompt, request, OnAnswer::ToComposer)
}

/// The message an edit cancelled goes back to the composer. Text already there stays, and the
/// message follows it, so that nothing typed is lost.
pub fn edited(drafts: &mut Drafts, agent: AgentId, prompt: Prompt) {
    let draft = Draft {
        text: prompt.text,
        images: prompt.images,
        quotes: Vec::new(),
    };
    sending::restore_draft(drafts, agent, draft);
}

/// The waiting row's label: "At 17:01 · when the limit resets", "At Tue 08:00", or for one that
/// could not go "Not sent: `<reason>`".
pub fn row_label(prompt: &ScheduledPrompt, now: SystemTime) -> String {
    if let Some(reason) = &prompt.failed {
        return format!("Not sent: {reason}");
    }
    let time = format::scheduled_time(prompt.at, now).unwrap_or_default();
    match prompt.trigger {
        SendTrigger::LimitReset => format!("At {time} · when the limit resets"),
        SendTrigger::Time => format!("At {time}"),
    }
}

/// The Messages block's line: "You · at 17:00", or "You · not sent".
pub fn message_meta(prompt: &ScheduledPrompt, now: SystemTime) -> String {
    if prompt.failed.is_some() {
        return "You · not sent".to_owned();
    }
    let time = format::scheduled_time(prompt.at, now).unwrap_or_default();
    format!("You · at {time}")
}

/// An idle agent whose last turn failed while its profile's plan is at its limit, with a reset to
/// come. An agent that already has a message to send later asks for nothing more.
pub fn limit_stop(state: &AppState, entry: &AgentEntry, now: SystemTime) -> Option<LimitStop> {
    let summary = &entry.summary;
    let scheduled = summary.next_scheduled_at.is_some() || !entry.scheduled_prompts().is_empty();
    if summary.status != AgentStatus::Idle || scheduled {
        return None;
    }
    let usage = profiles::plan_usage(state, MachineId::of(entry.id()), summary.profile)?;
    let (window, _, resets_at) = window_at_limit(usage, now)?;
    let last = entry.transcript.items().rev().find(|item| {
        item.parent.is_none()
            && matches!(item.body, ItemBody::TurnEnd(_) | ItemBody::UserMessage(_))
    })?;
    let ItemBody::TurnEnd(end) = &last.body else {
        return None;
    };
    if end.outcome != TurnOutcome::Failed {
        return None;
    }
    Some(LimitStop {
        turn_end: last.id,
        window,
        resets_at,
        at: after_reset(resets_at),
    })
}

/// The tooltip of the chat's "Continue at" button.
pub fn continue_title(stop: &LimitStop, now: SystemTime) -> String {
    let time = format::scheduled_time(stop.resets_at, now).unwrap_or_default();
    format!(
        "Sends \"{CONTINUE_TEXT}\" once the {} limit resets at {time}. The server sends it, even with this app closed.",
        window_word(stop.window)
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use cockpit_protocol::{
        AgentDetails, Base64, CostUsd, Image, ImageMediaType, Method, ResponseBody, TokenUsage,
        TranscriptItem, TurnEnd, UserMessage,
    };
    use jiff::civil;

    use super::*;
    use crate::state::fixtures::{MACHINE, state_with, summary, the_machine_mut};
    use crate::state::{Loadable, actions};

    const NOW_MILLIS: u64 = 1_800_000_000_000;

    fn now() -> SystemTime {
        Timestamp::from_unix_millis(NOW_MILLIS)
            .to_system_time()
            .unwrap()
    }

    fn after(minutes: u64) -> Timestamp {
        Timestamp::from_unix_millis(NOW_MILLIS + minutes * 60_000)
    }

    fn at(day: i8, hour: i8, minute: i8) -> DateTime {
        civil::date(2026, 12, day).at(hour, minute, 0, 0)
    }

    fn window(status: RateLimitStatus, resets_at: Timestamp) -> WindowUsage {
        WindowUsage {
            utilization: Some(0.42),
            resets_at: Some(resets_at),
            status,
            updated_at: None,
        }
    }

    fn usage(windows: &[(UsageWindow, WindowUsage)]) -> PlanUsage {
        PlanUsage {
            windows: windows.iter().copied().collect::<BTreeMap<_, _>>(),
        }
    }

    fn idle_agent_with(usage: PlanUsage) -> (AppState, AgentId) {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        the_machine_mut(&mut state).plan_usage = usage;
        (state, AgentId::new(1))
    }

    fn item(id: u32, body: ItemBody) -> TranscriptItem {
        TranscriptItem {
            id: ItemId::new(id),
            parent: None,
            body,
        }
    }

    fn failed_turn() -> Vec<TranscriptItem> {
        vec![
            item(
                1,
                ItemBody::UserMessage(UserMessage {
                    text: "Fix the parser".to_owned(),
                    images: Vec::new(),
                    sent_at: None,
                    origin: None,
                }),
            ),
            item(
                2,
                ItemBody::TurnEnd(TurnEnd {
                    duration: Duration::from_secs(40),
                    cost: CostUsd::new(0.1),
                    usage: TokenUsage::default(),
                    outcome: TurnOutcome::Failed,
                    error: Some("Claude usage limit reached".to_owned()),
                    ended_at: None,
                }),
            ),
        ]
    }

    fn with_items(state: &mut AppState, agent: AgentId, items: Vec<TranscriptItem>) {
        let entry = state.agents.get_mut(&agent).unwrap();
        for item in items {
            entry.transcript.append(item);
        }
    }

    #[test]
    fn the_menu_offers_the_reset_of_the_window_at_its_limit() {
        let (state, agent) = idle_agent_with(usage(&[
            (
                UsageWindow::FiveHour,
                window(RateLimitStatus::Allowed, after(120)),
            ),
            (
                UsageWindow::SevenDay,
                window(RateLimitStatus::Rejected, after(3_000)),
            ),
        ]));

        let choices = choices(&state, agent, now());

        let first = choices.first().unwrap();
        assert_eq!(first.label(), "When the weekly limit resets");
        assert_eq!(first.trigger(), SendTrigger::LimitReset);
        assert_eq!(first.at, after(3_001), "a minute after the reset");
        assert_eq!(
            first.kind,
            ChoiceKind::LimitReset {
                window: UsageWindow::SevenDay,
                plan: "Your plan, at its limit".to_owned(),
            }
        );
        let labels: Vec<String> = choices.iter().map(LaterChoice::label).collect();
        assert_eq!(labels[..2], ["When the weekly limit resets", "In 1 hour"]);
        assert!(matches!(choices[2].kind, ChoiceKind::Morning { .. }));
        assert_eq!(choices[1].at, after(60));
    }

    #[test]
    fn without_a_limit_the_menu_offers_the_five_hour_reset_with_the_plans_use() {
        let (state, agent) = idle_agent_with(usage(&[(
            UsageWindow::FiveHour,
            window(RateLimitStatus::Allowed, after(120)),
        )]));

        let choices = choices(&state, agent, now());

        assert_eq!(choices[0].label(), "When the 5-hour limit resets");
        assert_eq!(
            choices[0].kind,
            ChoiceKind::LimitReset {
                window: UsageWindow::FiveHour,
                plan: "Your plan, 42% used now".to_owned(),
            }
        );
    }

    #[test]
    fn a_plan_without_a_reset_to_come_has_no_reset_choice() {
        let (state, agent) = idle_agent_with(usage(&[
            (
                UsageWindow::FiveHour,
                window(RateLimitStatus::Rejected, after(0)),
            ),
            (
                UsageWindow::Overage,
                window(RateLimitStatus::Rejected, after(600)),
            ),
        ]));

        let kinds: Vec<ChoiceKind> = choices(&state, agent, now())
            .into_iter()
            .map(|choice| choice.kind)
            .collect();

        assert!(
            matches!(
                kinds.as_slice(),
                [ChoiceKind::InAnHour, ChoiceKind::Morning { .. }]
            ),
            "{kinds:?}"
        );
    }

    #[test]
    fn the_days_are_today_tomorrow_then_five_weekdays() {
        // A Monday.
        let today = civil::date(2026, 12, 14);

        assert_eq!(
            day_labels_on(today),
            [
                "Today",
                "Tomorrow",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday"
            ]
        );
    }

    #[test]
    fn the_morning_choice_is_todays_eight_before_it_else_tomorrows() {
        let morning = |now: DateTime| {
            let (at, today) = next_morning_on(now).unwrap();
            let choice = LaterChoice {
                kind: ChoiceKind::Morning { today },
                at: Timestamp::from_unix_millis(0),
                time: String::new(),
            };
            (at, choice.label())
        };

        assert_eq!(
            morning(at(14, 0, 30)),
            (at(14, 8, 0), "Today 08:00".to_owned())
        );
        assert_eq!(
            morning(at(14, 7, 59)),
            (at(14, 8, 0), "Today 08:00".to_owned())
        );
        assert_eq!(
            morning(at(14, 8, 0)),
            (at(15, 8, 0), "Tomorrow 08:00".to_owned())
        );
        assert_eq!(
            morning(at(31, 23, 50)),
            (
                civil::date(2027, 1, 1).at(8, 0, 0, 0),
                "Tomorrow 08:00".to_owned()
            )
        );
    }

    #[test]
    fn the_custom_time_reads_hours_and_minutes_and_refuses_a_time_past_today() {
        let now = at(14, 14, 52);

        assert_eq!(custom_on(now, 0, "16:30"), Ok(at(14, 16, 30)));
        assert_eq!(custom_on(now, 0, " 9:05 "), Err(CustomRefusal::Passed));
        assert_eq!(custom_on(now, 1, "9:05"), Ok(at(15, 9, 5)));
        assert_eq!(custom_on(now, 0, "14:52"), Err(CustomRefusal::Passed));
        for typed in ["", "16", "16:3", "24:00", "16:60", "4pm", "016:30"] {
            assert_eq!(
                custom_on(now, 0, typed),
                Err(CustomRefusal::NotATime),
                "{typed:?}"
            );
        }
        assert_eq!(
            CustomRefusal::Passed.message("9:05"),
            "9:05 has passed today: pick a later time or another day."
        );
    }

    #[test]
    fn a_custom_time_the_clock_shows_twice_is_its_next_showing() {
        // Paris: the clocks go from 03:00 back to 02:00 on 25 October 2026, and from 02:00 on to
        // 03:00 on 29 March.
        let paris = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        let moment = |text: &str| text.parse::<jiff::Timestamp>().unwrap();
        let custom = |now: &str, typed: &str| custom_moment(&paris, moment(now), 0, typed);

        assert_eq!(
            custom("2026-10-25T00:20:00Z", "02:50"),
            Ok(moment("2026-10-25T00:50:00Z")),
            "at 02:20 the first time, 02:50 is half an hour away"
        );
        assert_eq!(
            custom("2026-10-25T01:40:00Z", "02:50"),
            Ok(moment("2026-10-25T01:50:00Z")),
            "at 02:40 the second time, 02:50 is ten minutes away"
        );
        assert_eq!(
            custom("2026-03-29T00:00:00Z", "02:30"),
            Ok(moment("2026-03-29T01:30:00Z")),
            "the clock skips 02:30 that night: the message goes at 03:30"
        );
    }

    #[test]
    fn the_custom_line_suggests_a_round_time_an_hour_away() {
        let suggested = |now: DateTime| {
            let form = opened_form_on(now);
            (form.day, form.time)
        };

        assert_eq!(suggested(at(14, 14, 52)), (0, "16:00".to_owned()));
        assert_eq!(suggested(at(14, 15, 0)), (0, "16:00".to_owned()));
        assert_eq!(suggested(at(14, 15, 10)), (0, "16:30".to_owned()));
        assert_eq!(suggested(at(14, 22, 40)), (1, "00:00".to_owned()));
        assert_eq!(suggested(at(14, 23, 20)), (1, "00:30".to_owned()));
    }

    #[test]
    fn a_refused_custom_time_says_why_under_the_line_and_keeps_the_message() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Deploy the fix".to_owned();
        open(&mut state, agent, now());
        type_time(&mut state, "soon".to_owned());

        let sent = send_at_custom(&mut state, &mut drafts, agent, now());

        assert!(sent.is_empty());
        assert_eq!(
            state.ui.send_later.refusal.as_deref(),
            Some("Write the time as HH:MM, such as 16:30.")
        );
        assert_eq!(drafts.draft(agent).unwrap().text, "Deploy the fix");
        assert_eq!(state.ui.popover, Some(Popover::SendLater { agent }));
        type_time(&mut state, "16:30".to_owned());
        assert_eq!(state.ui.send_later.refusal, None, "typing clears it");
    }

    #[test]
    fn scheduling_takes_the_composers_message_and_images_and_empties_it() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let mut drafts = Drafts::default();
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(b"png"),
        };
        *drafts.draft_mut(agent) = Draft {
            text: "Deploy the fix".to_owned(),
            images: vec![image.clone()],
            quotes: Vec::new(),
        };
        state.ui.popover = Some(Popover::SendLater { agent });

        let sent = schedule(&mut state, &mut drafts, agent, after(90), SendTrigger::Time);

        let [
            Outgoing {
                request, purpose, ..
            },
        ] = sent.as_slice()
        else {
            panic!("expected one request, got {sent:?}");
        };
        assert_eq!(
            *request,
            Request::AgentSchedulePrompt(ScheduleParams {
                agent,
                prompt: Prompt {
                    text: "Deploy the fix".to_owned(),
                    images: vec![image],
                },
                at: after(90),
                trigger: SendTrigger::Time,
            })
        );
        assert!(matches!(purpose, Purpose::Schedule { .. }));
        assert!(drafts.draft(agent).unwrap().is_empty());
        assert_eq!(drafts.composer_writes(agent), 1);
        assert_eq!(state.ui.popover, None);
    }

    #[test]
    fn a_message_with_too_many_images_is_not_scheduled() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let mut drafts = Drafts::default();
        let heavy = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("A".repeat(6 * 1024 * 1024)),
        };
        drafts.draft_mut(agent).images = vec![heavy.clone(), heavy.clone(), heavy];

        let sent = schedule(&mut state, &mut drafts, agent, after(90), SendTrigger::Time);

        assert!(sent.is_empty());
        assert_eq!(drafts.draft(agent).map(|draft| draft.images.len()), Some(3));
        assert_eq!(state.ui.errors.len(), 1);
    }

    #[test]
    fn an_empty_composer_schedules_nothing() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let mut drafts = Drafts::default();

        let sent = schedule(&mut state, &mut drafts, agent, after(90), SendTrigger::Time);

        assert!(sent.is_empty());
    }

    #[test]
    fn an_edited_message_follows_the_text_already_in_the_composer() {
        let agent = AgentId::new(1);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Also run the linter".to_owned();
        let image = Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(b"png"),
        };

        edited(
            &mut drafts,
            agent,
            Prompt {
                text: "Deploy the fix".to_owned(),
                images: vec![image.clone()],
            },
        );

        let draft = drafts.draft(agent).unwrap();
        assert_eq!(draft.text, "Also run the linter\n\nDeploy the fix");
        assert_eq!(draft.images, [image]);
        assert_eq!(drafts.composer_writes(agent), 1);
    }

    #[test]
    fn an_agent_stopped_at_its_limit_offers_to_continue_after_the_reset() {
        let (mut state, agent) = idle_agent_with(usage(&[(
            UsageWindow::FiveHour,
            window(RateLimitStatus::Rejected, after(188)),
        )]));
        with_items(&mut state, agent, failed_turn());
        let entry = state.agents.get(&agent).unwrap();

        let stop = limit_stop(&state, entry, now()).unwrap();

        assert_eq!(
            stop,
            LimitStop {
                turn_end: ItemId::new(2),
                window: UsageWindow::FiveHour,
                resets_at: after(188),
                at: after(189),
            }
        );
        let sent = continue_after_reset(&mut state, &stop, agent);
        let twice = continue_after_reset(&mut state, &stop, agent);
        assert!(twice.is_empty(), "a second click sends nothing");
        assert_eq!(
            sent[0].request,
            schedule_request(
                agent,
                Prompt {
                    text: CONTINUE_TEXT.to_owned(),
                    images: Vec::new(),
                },
                after(189),
                SendTrigger::LimitReset,
            )
        );
    }

    #[test]
    fn the_continue_offer_needs_a_failed_last_turn_a_limit_and_nothing_scheduled() {
        let at_limit = usage(&[(
            UsageWindow::FiveHour,
            window(RateLimitStatus::Rejected, after(188)),
        )]);
        let (mut state, agent) = idle_agent_with(at_limit);
        with_items(&mut state, agent, failed_turn());
        let stop = |state: &AppState| limit_stop(state, state.agents.get(&agent).unwrap(), now());
        assert!(stop(&state).is_some());

        let mut scheduled = state.clone();
        scheduled
            .agents
            .get_mut(&agent)
            .unwrap()
            .summary
            .next_scheduled_at = Some(after(189));
        let mut allowed = state.clone();
        the_machine_mut(&mut allowed).plan_usage = usage(&[(
            UsageWindow::FiveHour,
            window(RateLimitStatus::Allowed, after(188)),
        )]);
        let mut working = state.clone();
        working.agents.get_mut(&agent).unwrap().summary.status = AgentStatus::Working;
        let mut asked_again = state.clone();
        with_items(
            &mut asked_again,
            agent,
            vec![item(
                3,
                ItemBody::UserMessage(UserMessage {
                    text: "Try again".to_owned(),
                    images: Vec::new(),
                    sent_at: None,
                    origin: None,
                }),
            )],
        );

        assert_eq!(stop(&scheduled), None);
        assert_eq!(stop(&allowed), None);
        assert_eq!(stop(&working), None);
        assert_eq!(stop(&asked_again), None);
    }

    #[test]
    fn a_second_click_sends_nothing_until_the_answer_comes() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let mut drafts = Drafts::default();
        let prompt = ScheduledPromptId::new(3);
        let queued = PromptId::new(4);

        let first = [
            send_now(&mut state, agent, prompt),
            cancel(&mut state, agent, ScheduledPromptId::new(5)),
            actions::send_queued(&mut state, agent, queued),
        ];
        let again = [
            send_now(&mut state, agent, prompt),
            edit(&mut state, agent, prompt),
            cancel(&mut state, agent, prompt),
            cancel(&mut state, agent, ScheduledPromptId::new(5)),
            actions::send_queued(&mut state, agent, queued),
            actions::cancel_queued(&mut state, agent, queued),
        ];
        let pending = Pending::Scheduled { agent, prompt };
        let busy = is_pending(&state, pending);
        crate::state::apply_response(
            &mut state,
            &mut drafts,
            Method::AgentSendScheduled,
            Purpose::Pending { pending },
            Ok(ResponseBody::Done),
            MACHINE,
        );

        assert!(first.iter().all(|sent| sent.len() == 1), "{first:?}");
        assert!(again.iter().all(Vec::is_empty), "{again:?}");
        assert!(busy);
        assert!(!is_pending(&state, pending), "the answer frees the button");
        assert_eq!(send_now(&mut state, agent, prompt).len(), 1);
    }

    #[test]
    fn a_pick_while_a_schedule_is_on_its_way_takes_nothing_from_the_composer() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent).text = "Deploy the fix".to_owned();
        let first = schedule(&mut state, &mut drafts, agent, after(90), SendTrigger::Time);
        drafts.draft_mut(agent).text = "Then the docs".to_owned();

        let second = schedule(&mut state, &mut drafts, agent, after(90), SendTrigger::Time);

        assert_eq!(first.len(), 1);
        assert!(second.is_empty());
        assert_eq!(drafts.draft(agent).unwrap().text, "Then the docs");
    }

    #[test]
    fn a_scheduled_row_says_when_and_why() {
        let prompt = |trigger| ScheduledPrompt {
            id: ScheduledPromptId::new(1),
            text: CONTINUE_TEXT.to_owned(),
            image_count: 0,
            at: Timestamp::from_unix_millis(NOW_MILLIS),
            trigger,
            created_at: Timestamp::from_unix_millis(NOW_MILLIS),
            failed: None,
            task: None,
        };
        let time = format::scheduled_time(Timestamp::from_unix_millis(NOW_MILLIS), now()).unwrap();

        assert_eq!(
            row_label(&prompt(SendTrigger::LimitReset), now()),
            format!("At {time} · when the limit resets")
        );
        assert_eq!(
            row_label(&prompt(SendTrigger::Time), now()),
            format!("At {time}")
        );
        assert_eq!(
            message_meta(&prompt(SendTrigger::Time), now()),
            format!("You · at {time}")
        );
        let failed = ScheduledPrompt {
            failed: Some("cannot start claude: the folder is gone".to_owned()),
            ..prompt(SendTrigger::LimitReset)
        };
        assert_eq!(
            row_label(&failed, now()),
            "Not sent: cannot start claude: the folder is gone"
        );
        assert_eq!(message_meta(&failed, now()), "You · not sent");
    }

    #[test]
    fn the_scheduled_prompts_come_with_the_details() {
        let (mut state, agent) = idle_agent_with(PlanUsage::default());
        let prompt = ScheduledPrompt {
            id: ScheduledPromptId::new(1),
            text: CONTINUE_TEXT.to_owned(),
            image_count: 0,
            at: after(60),
            trigger: SendTrigger::Time,
            created_at: after(0),
            failed: None,
            task: None,
        };
        state.agents.get_mut(&agent).unwrap().details = Loadable::Loaded(AgentDetails {
            scheduled_prompts: vec![prompt.clone()],
            ..AgentDetails::default()
        });

        assert_eq!(
            state.agents.get(&agent).unwrap().scheduled_prompts(),
            [prompt]
        );
    }
}
