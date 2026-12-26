//! How values read on screen: durations, token counts, costs, moments, and the words for
//! statuses, modes, models and scopes.

use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AgentStatus, AgentSummary, ClaudeRoute, Cores, CostUsd, Effort, HarnessKind, McpScope,
    McpServerStatus, PermissionMode, SubagentStatus, Timestamp, UsageWindow,
};
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;

/// A model Claude Code accepts by its alias, for the model menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelChoice {
    pub alias: &'static str,
    pub label: &'static str,
}

pub const OPUS: ModelChoice = ModelChoice {
    alias: "opus",
    label: "Opus",
};

pub const MODEL_CHOICES: [ModelChoice; 4] = [
    ModelChoice {
        alias: "fable",
        label: "Fable",
    },
    OPUS,
    ModelChoice {
        alias: "sonnet",
        label: "Sonnet",
    },
    ModelChoice {
        alias: "haiku",
        label: "Haiku",
    },
];

/// A plan window this full, in percent, is close to its limit.
pub const CLOSE_TO_LIMIT_PERCENT: u8 = 80;

/// Claude Code's modes in the mode menu.
const CLAUDE_CODE_MODES: [PermissionMode; 4] = [
    PermissionMode::Default,
    PermissionMode::AcceptEdits,
    PermissionMode::Plan,
    PermissionMode::Auto,
];

/// Codex has no plan mode here, and no mode that refuses without asking.
const CODEX_MODES: [PermissionMode; 4] = [
    PermissionMode::Default,
    PermissionMode::AcceptEdits,
    PermissionMode::Auto,
    PermissionMode::BypassPermissions,
];

/// The one mode of an ACP agent, whose program has modes of its own.
const ACP_MODES: [PermissionMode; 1] = [PermissionMode::Default];

/// The modes the mode menu offers for a program; the others show only when an agent already runs
/// in them.
pub fn mode_choices(harness: HarnessKind) -> &'static [PermissionMode] {
    match harness {
        HarnessKind::ClaudeCode => &CLAUDE_CODE_MODES,
        HarnessKind::Codex => &CODEX_MODES,
        HarnessKind::Acp => &ACP_MODES,
    }
}

/// The levels Claude Code has, which most models of another program have too.
pub const EFFORT_CHOICES: [Effort; 5] = [
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

/// The words of a model id that are not its family or version.
const MODEL_VENDOR: &str = "claude";

/// What starts a model id's suffix, as in "claude-opus-4-6[1m]".
const MODEL_SUFFIX: char = '[';

/// A model id part this long is a release date, not a version number.
const DATE_PART_LENGTH: usize = 8;

/// jiff's `strftime` format for a month's short name, as in "8 Nov".
const SHORT_MONTH: &str = "%b";

/// jiff's `strftime` format for a weekday's name, as in "Monday".
const WEEKDAY: &str = "%A";

/// jiff's `strftime` format for a weekday's short name, as in "Tue".
const SHORT_WEEKDAY: &str = "%a";

/// jiff's `strftime` format for a time to the minute, as in "09:05".
const TIME_TO_MINUTE: &str = "%H:%M";

/// What a time field says when its text is not a time.
pub const CLOCK_REFUSAL: &str = "Write the time as HH:MM, such as 16:30.";

/// jiff's `strftime` format for a time to the second, as in "09:05:42".
const TIME_TO_SECOND: &str = "%H:%M:%S";

/// The class of an idle agent whose background tasks still run.
const BACKGROUND_WORK_CLASS: &str = "background-work";

pub fn status_label(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::NeedsYou => "Needs you",
        AgentStatus::Working => "Working",
        AgentStatus::Idle => "Idle",
        AgentStatus::Exited => "Exited",
    }
}

/// The class that gives a status its colors in the stylesheet.
pub fn status_class(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::NeedsYou => "status-needs-you",
        AgentStatus::Working => "status-working",
        AgentStatus::Idle => "status-idle",
        AgentStatus::Exited => "status-exited",
    }
}

/// The background tasks that still run for an idle agent, which its status alone does not show.
fn background_work(summary: &AgentSummary) -> Option<u16> {
    (summary.status == AgentStatus::Idle && summary.background_running > 0)
        .then_some(summary.background_running)
}

/// An agent's status as the sidebar and the header say it.
pub fn agent_status_label(summary: &AgentSummary) -> String {
    match background_work(summary) {
        Some(count) => format!("Idle, {count} running in the background"),
        None => status_label(summary.status).to_owned(),
    }
}

/// An agent's status classes. An idle agent with background work shows the working color's ring.
pub fn agent_status_class(summary: &AgentSummary) -> String {
    let class = status_class(summary.status);
    match background_work(summary) {
        Some(_) => format!("{class} {BACKGROUND_WORK_CLASS}"),
        None => class.to_owned(),
    }
}

pub fn subagent_status_label(status: SubagentStatus) -> &'static str {
    match status {
        SubagentStatus::Running => "Running",
        SubagentStatus::NeedsYou => "Waits for you",
        SubagentStatus::Done => "Done",
        SubagentStatus::Failed => "Failed",
        SubagentStatus::Stopped => "Stopped",
    }
}

/// The class that gives a subagent's status its colors: an agent's, or green and red for the
/// way it ended.
pub fn subagent_status_class(status: SubagentStatus) -> &'static str {
    match status {
        SubagentStatus::Running => status_class(AgentStatus::Working),
        SubagentStatus::NeedsYou => status_class(AgentStatus::NeedsYou),
        SubagentStatus::Done => "status-done",
        SubagentStatus::Failed => "status-failed",
        SubagentStatus::Stopped => status_class(AgentStatus::Exited),
    }
}

/// The mode as its program names it.
pub fn mode_label(harness: HarnessKind, mode: PermissionMode) -> &'static str {
    match (harness, mode) {
        // An ACP agent has no other mode.
        (HarnessKind::Acp, _) => "As its program asks",
        (_, PermissionMode::Default) => "Ask first",
        (HarnessKind::ClaudeCode, PermissionMode::AcceptEdits) => "Accept edits",
        (HarnessKind::Codex, PermissionMode::AcceptEdits) => "Work in the folder",
        (_, PermissionMode::Plan) => "Plan",
        (HarnessKind::ClaudeCode, PermissionMode::Auto) => "Auto",
        (HarnessKind::Codex, PermissionMode::Auto) => "Auto review",
        (_, PermissionMode::DontAsk) => "Don't ask",
        (HarnessKind::ClaudeCode, PermissionMode::BypassPermissions) => "Bypass permissions",
        (HarnessKind::Codex, PermissionMode::BypassPermissions) => "Full access",
    }
}

pub fn mode_description(harness: HarnessKind, mode: PermissionMode) -> &'static str {
    match (harness, mode) {
        (HarnessKind::Acp, _) => "The program's own settings say what it asks you",
        (HarnessKind::ClaudeCode, PermissionMode::Default) => "Asks before edits and commands",
        (HarnessKind::Codex, PermissionMode::Default) => {
            "Runs commands that only read, asks before the others and before edits"
        }
        (HarnessKind::ClaudeCode, PermissionMode::AcceptEdits) => {
            "Edits files without asking, asks before commands"
        }
        (HarnessKind::Codex, PermissionMode::AcceptEdits) => {
            "Edits and runs commands in its folder, asks before it leaves it"
        }
        (_, PermissionMode::Plan) => "Reads and plans, changes nothing",
        (HarnessKind::ClaudeCode, PermissionMode::Auto) => {
            "A classifier approves most actions, asks for the rest"
        }
        (HarnessKind::Codex, PermissionMode::Auto) => {
            "Works in its folder. Codex's own reviewer answers for the rest"
        }
        (_, PermissionMode::DontAsk) => "Refuses what the settings do not allow, without asking",
        (HarnessKind::ClaudeCode, PermissionMode::BypassPermissions) => {
            "Runs everything without asking"
        }
        (HarnessKind::Codex, PermissionMode::BypassPermissions) => {
            "Runs everything without asking, anywhere on the machine"
        }
    }
}

pub fn effort_label(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "Low",
        Effort::Medium => "Medium",
        Effort::High => "High",
        Effort::Xhigh => "Extra high",
        Effort::Max => "Max",
        Effort::Ultra => "Ultra",
        Effort::Persistent => "Persistent",
    }
}

/// For the effort buttons of the model menu.
pub fn effort_short_label(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "Low",
        Effort::Medium => "Med",
        Effort::High => "High",
        Effort::Xhigh => "X-high",
        Effort::Max => "Max",
        Effort::Ultra => "Ultra",
        Effort::Persistent => "Persist",
    }
}

/// "claude-opus-5-5" reads "Opus 5.5", "claude-sonnet-4-5-20250929" reads "Sonnet 4.5". An id
/// in another shape stays as it is.
pub fn model_label(model: &str) -> String {
    let id = model.split(MODEL_SUFFIX).next().unwrap_or(model);
    let mut family: Vec<String> = Vec::new();
    let mut version: Vec<&str> = Vec::new();
    for part in id.split('-') {
        if part.is_empty() || part.eq_ignore_ascii_case(MODEL_VENDOR) {
            continue;
        }
        if part.chars().all(|character| character.is_ascii_digit()) {
            if part.len() < DATE_PART_LENGTH {
                version.push(part);
            }
            continue;
        }
        if !part
            .chars()
            .all(|character| character.is_ascii_alphabetic())
        {
            return model.to_owned();
        }
        family.push(capitalized(part));
    }
    if family.is_empty() {
        return model.to_owned();
    }
    let mut label = family.join(" ");
    if !version.is_empty() {
        label.push(' ');
        label.push_str(&version.join("."));
    }
    label
}

/// The model menu's alias for the family of the id Claude Code reports: "claude-opus-5-5" is
/// "opus". `None` for a family the menu does not offer.
pub fn model_alias(model: &str) -> Option<&'static str> {
    let id = model.split(MODEL_SUFFIX).next().unwrap_or(model);
    MODEL_CHOICES
        .iter()
        .map(|choice| choice.alias)
        .find(|alias| id.split('-').any(|part| part.eq_ignore_ascii_case(alias)))
}

/// The model menu's name for the family of the id Claude Code reports: "claude-opus-5-5" reads
/// "Opus". An id of a family the menu does not offer reads as [`model_label`] has it.
pub fn model_menu_label(model: &str) -> String {
    let choice = model_alias(model)
        .and_then(|alias| MODEL_CHOICES.iter().find(|choice| choice.alias == alias));
    choice.map_or_else(|| model_label(model), |choice| choice.label.to_owned())
}

fn capitalized(word: &str) -> String {
    let mut characters = word.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

pub fn window_label(window: UsageWindow) -> &'static str {
    match window {
        UsageWindow::FiveHour => "5-hour window",
        UsageWindow::SevenDay => "7-day window",
        UsageWindow::SevenDayOpus => "7-day window, Opus",
        UsageWindow::SevenDaySonnet => "7-day window, Sonnet",
        UsageWindow::Overage => "Extra usage",
    }
}

/// A window's name where room is short, as on a closed profile card of the Profiles page.
pub fn window_short_label(window: UsageWindow) -> &'static str {
    match window {
        UsageWindow::FiveHour => "5-hour",
        UsageWindow::SevenDay => "7-day",
        UsageWindow::SevenDayOpus => "7-day Opus",
        UsageWindow::SevenDaySonnet => "7-day Sonnet",
        UsageWindow::Overage => "Extra usage",
    }
}

pub fn scope_word(scope: McpScope) -> &'static str {
    match scope {
        McpScope::User => "user",
        McpScope::Project => "project",
        McpScope::Local => "local",
        McpScope::Dynamic => "dynamic",
        McpScope::Enterprise => "enterprise",
        McpScope::Managed => "managed",
        McpScope::ClaudeAi => "claude.ai",
    }
}

/// Whether `claude mcp remove` can remove a server of this scope.
pub fn removable_scope(scope: McpScope) -> bool {
    matches!(scope, McpScope::User | McpScope::Project | McpScope::Local)
}

/// The route's name where room is short, as on the header's chip.
pub fn route_short_label(route: ClaudeRoute) -> &'static str {
    match route {
        ClaudeRoute::Anthropic => "Anthropic",
        ClaudeRoute::Bedrock => "Bedrock",
        ClaudeRoute::Vertex => "Vertex AI",
        ClaudeRoute::Foundry => "Foundry",
        ClaudeRoute::CustomServer => "Custom server",
    }
}

/// The service a profile's agents send their requests to.
pub fn route_label(route: ClaudeRoute) -> &'static str {
    match route {
        ClaudeRoute::Anthropic => "Anthropic",
        ClaudeRoute::Bedrock => "Amazon Bedrock",
        ClaudeRoute::Vertex => "Google Vertex AI",
        ClaudeRoute::Foundry => "Microsoft Foundry",
        ClaudeRoute::CustomServer => "A custom server",
    }
}

pub fn mcp_status_label(status: McpServerStatus) -> &'static str {
    match status {
        McpServerStatus::Connected => "Connected",
        McpServerStatus::Failed => "Failed",
        McpServerStatus::NeedsAuth => "Needs sign-in",
        McpServerStatus::Pending => "Connecting",
        McpServerStatus::Disabled => "Disabled",
    }
}

pub fn mcp_status_class(status: McpServerStatus) -> &'static str {
    match status {
        McpServerStatus::Connected => "mcp-connected",
        McpServerStatus::Failed => "mcp-failed",
        McpServerStatus::NeedsAuth => "mcp-needs-auth",
        McpServerStatus::Pending => "mcp-pending",
        McpServerStatus::Disabled => "mcp-disabled",
    }
}

/// The daemon's message as a sentence.
pub fn sentence(message: &str) -> String {
    format!("{}.", capitalized(message))
}

/// "3 files", "1 file".
pub fn count(number: usize, singular: &str, plural: &str) -> String {
    let noun = if number == 1 { singular } else { plural };
    format!("{number} {noun}")
}

/// "950", "127,739", "2,100,000".
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// "12 s", "1 min 42 s", "3 h 12 min".
pub fn duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
    match (hours, minutes, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, 0) => format!("{minutes} min"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, 0, _) => format!("{hours} h"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

/// The largest whole unit only, for a narrow place: "12 s", "4 min", "2 h", "3 d".
pub fn elapsed(duration: Duration) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    match duration.as_secs() {
        seconds @ 0..MINUTE => format!("{seconds} s"),
        seconds @ MINUTE..HOUR => format!("{} min", seconds / MINUTE),
        seconds @ HOUR..DAY => format!("{} h", seconds / HOUR),
        seconds => format!("{} d", seconds / DAY),
    }
}

/// The time from `moment` to `now`, or zero when `moment` is later, as with a daemon whose clock
/// runs ahead of this machine's.
pub fn since(moment: Timestamp, now: SystemTime) -> Duration {
    moment
        .to_system_time()
        .and_then(|time| now.duration_since(time).ok())
        .unwrap_or_default()
}

/// "950", "12k", "88.3k", "1.2M".
pub fn tokens(count: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const MILLION: u64 = 1_000_000;
    let scaled = |value: u64, unit: u64, suffix: &str| -> String {
        let tenths = value / (unit / 10);
        if tenths.is_multiple_of(10) || tenths >= 1000 {
            format!("{}{suffix}", tenths / 10)
        } else {
            format!("{}.{}{suffix}", tenths / 10, tenths % 10)
        }
    };
    if count >= MILLION {
        scaled(count, MILLION, "M")
    } else if count >= THOUSAND {
        scaled(count, THOUSAND, "k")
    } else {
        count.to_string()
    }
}

/// A file's size, to the nearest tenth: "512 B", "4.2 KB", "13 MB", "2.1 GB", in units of 1,024
/// bytes.
pub fn bytes(size: u64) -> String {
    if size < 1024 {
        return format!("{size} B");
    }
    let unit = byte_unit(size);
    let name = unit.name;
    let tenths = tenths_of(size, unit.bytes);
    if tenths >= 100 {
        format!("{} {name}", tenths / 10)
    } else {
        format!("{}.{} {name}", tenths / 10, tenths % 10)
    }
}

/// How much of a size is done, both in the whole's unit: "11.2 of 17.0 MB", "300 of 512 B".
pub fn bytes_of(done: u64, whole: u64) -> String {
    if whole < 1024 {
        return format!("{done} of {whole} B");
    }
    let unit = byte_unit(whole);
    let amount = |size| {
        let tenths = tenths_of(size, unit.bytes);
        format!("{}.{}", tenths / 10, tenths % 10)
    };
    format!("{} of {} {}", amount(done), amount(whole), unit.name)
}

struct ByteUnit {
    name: &'static str,
    bytes: u128,
}

/// The unit a size of at least 1,024 bytes shows in. It is picked on the rounded size, so that
/// 1023.96 KB reads "1.0 MB".
fn byte_unit(size: u64) -> ByteUnit {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut unit_bytes: u128 = 1024;
    let mut unit = 0;
    while tenths_of(size, unit_bytes) >= 10_240 && unit + 1 < UNITS.len() {
        unit_bytes *= 1024;
        unit += 1;
    }
    ByteUnit {
        name: UNITS.get(unit).copied().unwrap_or_default(),
        bytes: unit_bytes,
    }
}

/// The tenths of a unit in a size, to the nearest.
fn tenths_of(size: u64, unit_bytes: u128) -> u128 {
    (u128::from(size) * 10 + unit_bytes / 2) / unit_bytes
}

/// "$3.40".
pub fn cost(cost: CostUsd) -> String {
    format!("${:.2}", cost.get())
}

/// Cores in use, with one decimal: "18.4".
pub fn cores(cores: Cores) -> String {
    format!("{:.1}", cores.get())
}

/// A gigabyte of 2^30 bytes, as `free` and the kernel count memory.
const GIGABYTE: u64 = 1 << 30;

/// "412 MB" under a gigabyte, "22.1 GB", and without the decimal from 100 GB: "312 GB".
pub fn memory(bytes: u64) -> String {
    const MEGABYTE: u64 = 1 << 20;
    let megabytes = bytes.saturating_add(MEGABYTE / 2) / MEGABYTE;
    if megabytes < 1024 {
        return format!("{megabytes} MB");
    }
    format!("{} GB", gigabytes(bytes, bytes))
}

/// "312 / 503 GB": the total decides whether both show a decimal.
pub fn memory_of(used: u64, total: u64) -> String {
    format!(
        "{} / {} GB",
        gigabytes(used, total),
        gigabytes(total, total)
    )
}

fn gigabytes(bytes: u64, scale: u64) -> String {
    const NO_DECIMAL_FROM: u64 = 100 * GIGABYTE;
    let half = GIGABYTE / 2;
    if scale >= NO_DECIMAL_FROM {
        return (bytes.saturating_add(half) / GIGABYTE).to_string();
    }
    let tenths = bytes.saturating_mul(10).saturating_add(half) / GIGABYTE;
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// A rate limit's utilization, from 0 to 1, as a whole percentage.
pub fn percent(utilization: f64) -> u8 {
    let clamped = (utilization * 100.0).round().clamp(0.0, 100.0);
    // In 0..=100 after the clamp, so the cast is exact.
    clamped as u8
}

/// Whole minutes until `moment`, rounded up; `None` once it has passed.
pub fn minutes_until(moment: Timestamp, now: SystemTime) -> Option<u64> {
    let remaining = moment.to_system_time()?.duration_since(now).ok()?;
    if remaining.is_zero() {
        return None;
    }
    Some(remaining.as_secs().div_ceil(60))
}

/// `None` past jiff's calendar, which ends in the year 9999.
fn local(moment: Timestamp) -> Option<DateTime> {
    let millis = i64::try_from(moment.unix_millis()).ok()?;
    let moment = jiff::Timestamp::from_millisecond(millis).ok()?;
    Some(TimeZone::system().to_datetime(moment))
}

/// A clock past either end of jiff's calendar reads as that end.
fn local_now(now: SystemTime) -> DateTime {
    let now = jiff::Timestamp::try_from(now).unwrap_or(if now < SystemTime::UNIX_EPOCH {
        jiff::Timestamp::MIN
    } else {
        jiff::Timestamp::MAX
    });
    TimeZone::system().to_datetime(now)
}

/// The local time of day, to the second: "14:07:11".
pub fn time_of_day(moment: Timestamp) -> Option<String> {
    Some(local(moment)?.strftime(TIME_TO_SECOND).to_string())
}

/// The local time of day, to the minute: "14:07".
pub fn time_to_minute(moment: Timestamp) -> Option<String> {
    Some(local(moment)?.strftime(TIME_TO_MINUTE).to_string())
}

/// A day's weekday by name: "Wednesday".
pub fn weekday(day: Date) -> String {
    day.strftime(WEEKDAY).to_string()
}

/// The day `now` falls on, in this computer's time zone.
pub fn local_day(now: SystemTime) -> Date {
    local_now(now).date()
}

/// The local time of day at `now`, to the second: "14:07:11".
pub fn local_clock(now: SystemTime) -> String {
    local_now(now).strftime(TIME_TO_SECOND).to_string()
}

/// When a message was sent, under it in the chat: "13:38" today, "Yesterday 17:05", "8 Nov 09:12"
/// this year, "8 Nov 2025 09:12" before.
pub fn message_time(moment: Timestamp, today: Date) -> Option<String> {
    Some(message_time_on(local(moment)?, today))
}

fn message_time_on(moment: DateTime, today: Date) -> String {
    let time = moment.strftime(TIME_TO_MINUTE);
    match (today - moment.date()).get_days() {
        0 => time.to_string(),
        1 => format!("Yesterday {time}"),
        _ if moment.year() == today.year() => {
            format!("{} {} {time}", moment.day(), moment.strftime(SHORT_MONTH))
        }
        _ => format!(
            "{} {} {} {time}",
            moment.day(),
            moment.strftime(SHORT_MONTH),
            moment.year()
        ),
    }
}

/// A moment inside a sentence: "at 13:38", "yesterday at 17:05", "on 8 Nov at 09:12".
pub fn moment_in_sentence(moment: Timestamp, today: Date) -> Option<String> {
    Some(moment_in_sentence_on(local(moment)?, today))
}

fn moment_in_sentence_on(moment: DateTime, today: Date) -> String {
    let time = moment.strftime(TIME_TO_MINUTE);
    match (today - moment.date()).get_days() {
        0 => format!("at {time}"),
        1 => format!("yesterday at {time}"),
        _ if moment.year() == today.year() => {
            format!(
                "on {} {} at {time}",
                moment.day(),
                moment.strftime(SHORT_MONTH)
            )
        }
        _ => format!(
            "on {} {} {} at {time}",
            moment.day(),
            moment.strftime(SHORT_MONTH),
            moment.year()
        ),
    }
}

/// When a count started, after "since": "today at 14:32", "20 Dec" this year, "20 Dec 2025"
/// before.
pub fn count_start(moment: Timestamp, today: Date) -> Option<String> {
    Some(count_start_on(local(moment)?, today))
}

fn count_start_on(moment: DateTime, today: Date) -> String {
    if moment.date() == today {
        return format!("today at {}", moment.strftime(TIME_TO_MINUTE));
    }
    if moment.year() == today.year() {
        return format!("{} {}", moment.day(), moment.strftime(SHORT_MONTH));
    }
    format!(
        "{} {} {}",
        moment.day(),
        moment.strftime(SHORT_MONTH),
        moment.year()
    )
}

/// The whole moment, for a tooltip: "Wednesday 12 Nov 2026, 13:38:05".
pub fn full_time(moment: Timestamp) -> Option<String> {
    let moment = local(moment)?;
    Some(format!(
        "{} {} {} {}, {}",
        moment.strftime(WEEKDAY),
        moment.day(),
        moment.strftime(SHORT_MONTH),
        moment.year(),
        moment.strftime(TIME_TO_SECOND)
    ))
}

/// When a plan window resets: "at 16:00, in 3 h 12 min" today, "Monday at 09:00" within a week.
/// A reset that passed reads "Reset 24 Nov at 01:20".
pub fn reset_time(moment: Timestamp, now: SystemTime) -> Option<String> {
    let when = clock_time(local(moment)?, local_now(now));
    let remaining = moment.to_system_time()?.duration_since(now).ok();
    Some(match remaining {
        Some(remaining) if remaining < Duration::from_secs(24 * 3600) => {
            let rounded = Duration::from_secs(remaining.as_secs() / 60 * 60);
            format!("Resets {when}, in {}", duration(rounded))
        }
        Some(_) => format!("Resets {when}"),
        None => format!("Reset {when}"),
    })
}

/// The same where room is short: "2 h 10 min" within a day, "Wed 09:00" within a week, "8 Nov"
/// later. `None` once it passed.
pub fn reset_short(moment: Timestamp, now: SystemTime) -> Option<String> {
    let remaining = moment.to_system_time()?.duration_since(now).ok()?;
    if remaining < Duration::from_secs(60) {
        return Some(duration(remaining));
    }
    if remaining < Duration::from_secs(24 * 3600) {
        return Some(duration(Duration::from_secs(remaining.as_secs() / 60 * 60)));
    }
    let moment = local(moment)?;
    let days = (moment.date() - local_now(now).date()).get_days();
    Some(if days <= 6 {
        moment.strftime("%a %H:%M").to_string()
    } else {
        format!("{} {}", moment.day(), moment.strftime(SHORT_MONTH))
    })
}

/// "at 16:00" the same day, "Monday at 09:00" within a week, "8 Nov at 09:00" later.
fn clock_time(moment: DateTime, now: DateTime) -> String {
    let time = moment.strftime(TIME_TO_MINUTE);
    let days = (moment.date() - now.date()).get_days();
    match days {
        0 => format!("at {time}"),
        1..=6 => format!("{} at {time}", moment.strftime(WEEKDAY)),
        _ => format!(
            "{} {} at {time}",
            moment.day(),
            moment.strftime(SHORT_MONTH)
        ),
    }
}

/// When a scheduled message goes, in a narrow place: "17:00" today, "Tue 08:00" within a week,
/// "15 Dec 08:00" later.
pub fn scheduled_time(moment: Timestamp, now: SystemTime) -> Option<String> {
    Some(scheduled_time_on(local(moment)?, local_now(now)))
}

fn scheduled_time_on(moment: DateTime, now: DateTime) -> String {
    let time = moment.strftime(TIME_TO_MINUTE);
    match (moment.date() - now.date()).get_days() {
        0 => time.to_string(),
        1..=6 => format!("{} {time}", moment.strftime(SHORT_WEEKDAY)),
        _ => format!("{} {} {time}", moment.day(), moment.strftime(SHORT_MONTH)),
    }
}

/// A time typed in a time field, on the 24-hour clock: "16:30" or "9:05", whole minutes.
pub fn parse_clock(text: &str) -> Option<Time> {
    let (hours, minutes) = text.trim().split_once(':')?;
    if minutes.len() != 2 || hours.is_empty() || hours.len() > 2 {
        return None;
    }
    let hours: i8 = hours.parse().ok()?;
    let minutes: i8 = minutes.parse().ok()?;
    Time::new(hours, minutes, 0, 0).ok()
}

/// A moment among a task's next runs: "Tue 15 Dec 02:00".
pub fn day_and_time(moment: Timestamp) -> Option<String> {
    let moment = local(moment)?;
    Some(format!(
        "{} {} {} {}",
        moment.strftime(SHORT_WEEKDAY),
        moment.day(),
        moment.strftime(SHORT_MONTH),
        moment.strftime(TIME_TO_MINUTE)
    ))
}

/// When a task last ran: "11:00" today, "Mon 7 Dec" before.
pub fn run_day(moment: Timestamp, now: SystemTime) -> Option<String> {
    let moment = local(moment)?;
    if moment.date() == local_now(now).date() {
        return Some(moment.strftime(TIME_TO_MINUTE).to_string());
    }
    Some(format!(
        "{} {} {}",
        moment.strftime(SHORT_WEEKDAY),
        moment.day(),
        moment.strftime(SHORT_MONTH)
    ))
}

/// How long until `moment`: "in 12 min", "in 3 h 8 min", "in 2 days". A moment that passed reads
/// [`NOW`].
pub fn time_until(moment: Timestamp, now: SystemTime) -> String {
    const DAY: u64 = 24 * 60 * 60;
    let remaining = moment
        .to_system_time()
        .and_then(|moment| moment.duration_since(now).ok())
        .unwrap_or_default();
    match remaining.as_secs() {
        0 => NOW.to_owned(),
        1..60 => "in less than a minute".to_owned(),
        seconds @ 60..DAY => format!("in {}", duration(Duration::from_secs(seconds / 60 * 60))),
        seconds => {
            let days = usize::try_from(seconds / DAY).unwrap_or(usize::MAX);
            format!("in {}", count(days, "day", "days"))
        }
    }
}

/// What `ago` says for less than a minute.
pub const NOW: &str = "now";

/// "now", "5 min ago", "2 h ago", "yesterday", "3 days ago", "8 Nov".
pub fn ago(moment: Timestamp, now: SystemTime) -> String {
    match past(moment, now) {
        Past::Now => NOW.to_owned(),
        Past::Ago(words) | Past::Date(words) => words,
    }
}

/// `ago` within a sentence, after a verb: "just now", "5 min ago", "yesterday", "on 8 Nov".
pub fn ago_in_sentence(moment: Timestamp, now: SystemTime) -> String {
    match past(moment, now) {
        Past::Now => "just now".to_owned(),
        Past::Ago(words) => words,
        Past::Date(date) => format!("on {date}"),
    }
}

/// How long ago a moment was, in words.
#[derive(Debug, PartialEq, Eq)]
enum Past {
    /// Less than a minute ago, or a moment the clocks cannot place.
    Now,
    /// "5 min ago", "yesterday", "3 days ago".
    Ago(String),
    /// "8 Nov", a week ago or more.
    Date(String),
}

fn past(moment: Timestamp, now: SystemTime) -> Past {
    let (Some(then), Some(elapsed)) = (
        local(moment),
        moment
            .to_system_time()
            .and_then(|time| now.duration_since(time).ok()),
    ) else {
        return Past::Now;
    };
    past_between(then, local_now(now), elapsed)
}

fn past_between(then: DateTime, now: DateTime, elapsed: Duration) -> Past {
    let minutes = elapsed.as_secs() / 60;
    let days = (now.date() - then.date()).get_days();
    match (minutes, days) {
        (0, _) => Past::Now,
        (1..=59, _) => Past::Ago(format!("{minutes} min ago")),
        (_, 0) => Past::Ago(format!("{} h ago", minutes / 60)),
        (_, 1) => Past::Ago("yesterday".to_owned()),
        (_, 2..=6) => Past::Ago(format!("{days} days ago")),
        _ => Past::Date(format!("{} {}", then.day(), then.strftime(SHORT_MONTH))),
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil;

    use super::*;

    #[test]
    fn cores_and_memory_read_as_the_mockups_show_them() {
        const GIB: u64 = 1 << 30;

        assert_eq!(cores(Cores::new(18.44)), "18.4");
        assert_eq!(cores(Cores::new(0.0)), "0.0");
        assert_eq!(memory(22 * GIB + GIB / 10), "22.1 GB");
        assert_eq!(memory(GIB * 4 / 10), "410 MB");
        assert_eq!(memory(3 << 20), "3 MB");
        assert_eq!(memory(312 * GIB), "312 GB");
        assert_eq!(memory_of(312 * GIB, 503 * GIB), "312 / 503 GB");
        assert_eq!(memory_of(6 * GIB, 16 * GIB), "6.0 / 16.0 GB");
    }

    #[test]
    fn grouped_puts_a_comma_every_three_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(950), "950");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(127_739), "127,739");
        assert_eq!(grouped(2_100_000), "2,100,000");
    }

    fn at(day: i8, hour: i8, minute: i8) -> DateTime {
        civil::date(2026, 11, day).at(hour, minute, 0, 0)
    }

    #[test]
    fn a_part_of_a_size_shows_in_the_units_of_the_whole() {
        const MB: u64 = 1024 * 1024;
        assert_eq!(bytes_of(0, 17 * MB), "0.0 of 17.0 MB");
        assert_eq!(bytes_of(MB * 56 / 5, 17 * MB), "11.2 of 17.0 MB");
        assert_eq!(bytes_of(300, 512), "300 of 512 B");
        assert_eq!(bytes_of(1024, 1024), "1.0 of 1.0 KB");
        assert_eq!(bytes_of(0, 1024 * MB - 1), "0.0 of 1.0 GB");
    }

    #[test]
    fn sizes_read_in_the_largest_whole_unit() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(4_300), "4.2 KB");
        assert_eq!(bytes(13 * 1024 * 1024 + 1), "13 MB");
        assert_eq!(bytes(2_254_857_830), "2.1 GB");
    }

    #[test]
    fn a_size_just_under_a_unit_reads_in_that_unit() {
        const MIB: u64 = 1 << 20;

        assert_eq!(bytes(1_048_535), "1.0 MB");
        assert_eq!(bytes(1_047_000), "1022 KB");
        assert_eq!(memory(1023 * MIB + MIB * 6 / 10), "1.0 GB");
        assert_eq!(memory(1023 * MIB), "1023 MB");
    }

    #[test]
    fn a_sparse_file_of_two_exbibytes_shows_its_size() {
        assert_eq!(bytes(1 << 61), "2097152 TB");
        assert_eq!(bytes(u64::MAX), "16777216 TB");
    }

    #[test]
    fn model_ids_read_as_family_and_version() {
        assert_eq!(model_label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_label("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_label("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_label("opus"), "Opus");
        assert_eq!(model_label("claude-opus-4-6[1m]"), "Opus 4.6");
        assert_eq!(model_label("gpt-4o"), "gpt-4o");
    }

    #[test]
    fn model_ids_map_to_the_menu_alias_of_their_family() {
        assert_eq!(model_alias("claude-opus-5-5"), Some("opus"));
        assert_eq!(model_alias("claude-sonnet-4-5-20250929"), Some("sonnet"));
        assert_eq!(model_alias("claude-3-5-haiku-20241022"), Some("haiku"));
        assert_eq!(model_alias("claude-opus-4-6[1m]"), Some("opus"));
        assert_eq!(model_alias("sonnet"), Some("sonnet"));
        assert_eq!(model_alias("claude-mythical-1"), None);
        assert_eq!(model_alias("gpt-4o"), None);
    }

    #[test]
    fn model_ids_read_as_their_menu_name() {
        assert_eq!(model_menu_label("claude-opus-5-5"), "Opus");
        assert_eq!(model_menu_label("claude-3-5-haiku-20241022"), "Haiku");
        assert_eq!(model_menu_label("claude-mythical-1"), "Mythical 1");
        assert_eq!(model_menu_label("gpt-4o"), "gpt-4o");
    }

    #[test]
    fn fable_heads_the_model_menu_and_its_ids_map_to_it() {
        let labels: Vec<&str> = MODEL_CHOICES.iter().map(|choice| choice.label).collect();

        assert_eq!(labels, ["Fable", "Opus", "Sonnet", "Haiku"]);
        assert_eq!(model_alias("claude-fable-5-2"), Some("fable"));
        assert_eq!(model_label("claude-fable-5-2"), "Fable 5.2");
    }

    #[test]
    fn durations_read_in_the_largest_units() {
        assert_eq!(duration(Duration::from_secs(12)), "12 s");
        assert_eq!(duration(Duration::from_secs(102)), "1 min 42 s");
        assert_eq!(duration(Duration::from_secs(240)), "4 min");
        assert_eq!(
            duration(Duration::from_secs(3 * 3600 + 12 * 60 + 5)),
            "3 h 12 min"
        );
        assert_eq!(duration(Duration::from_secs(7200)), "2 h");
    }

    #[test]
    fn elapsed_times_read_in_one_whole_unit() {
        assert_eq!(elapsed(Duration::ZERO), "0 s");
        assert_eq!(elapsed(Duration::from_millis(12_900)), "12 s");
        assert_eq!(elapsed(Duration::from_secs(59)), "59 s");
        assert_eq!(elapsed(Duration::from_secs(60)), "1 min");
        assert_eq!(elapsed(Duration::from_secs(4 * 60 + 59)), "4 min");
        assert_eq!(elapsed(Duration::from_secs(2 * 3600 + 59 * 60)), "2 h");
        assert_eq!(elapsed(Duration::from_secs(24 * 3600)), "1 d");
        assert_eq!(
            elapsed(Duration::from_secs(3 * 24 * 3600 + 5 * 3600)),
            "3 d"
        );
    }

    #[test]
    fn the_time_since_a_later_moment_is_zero() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);

        assert_eq!(
            since(Timestamp::from_unix_millis(988_000), now),
            Duration::from_secs(12)
        );
        assert_eq!(
            since(Timestamp::from_unix_millis(1_005_000), now),
            Duration::ZERO
        );
    }

    #[test]
    fn token_counts_shorten() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(12_000), "12k");
        assert_eq!(tokens(88_340), "88.3k");
        assert_eq!(tokens(200_000), "200k");
        assert_eq!(tokens(1_250_000), "1.2M");
    }

    #[test]
    fn costs_and_percentages() {
        assert_eq!(cost(CostUsd::new(3.4)), "$3.40");
        assert_eq!(percent(0.424), 42);
        assert_eq!(percent(1.7), 100);
        assert_eq!(percent(-0.1), 0);
    }

    #[test]
    fn minutes_until_rounds_up_and_ends() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let soon = Timestamp::from_unix_millis(1_000_000 + 61_000);
        let past = Timestamp::from_unix_millis(999_000);

        assert_eq!(minutes_until(soon, now), Some(2));
        assert_eq!(minutes_until(past, now), None);
    }

    #[test]
    fn a_message_time_names_the_day_only_when_it_is_not_today() {
        let today = at(12, 13, 40).date();
        let last_year = civil::date(2025, 11, 8).at(9, 12, 0, 0);

        assert_eq!(message_time_on(at(12, 13, 38), today), "13:38");
        assert_eq!(message_time_on(at(11, 17, 5), today), "Yesterday 17:05");
        assert_eq!(message_time_on(at(8, 9, 12), today), "8 Nov 09:12");
        assert_eq!(message_time_on(last_year, today), "8 Nov 2025 09:12");
        assert_eq!(moment_in_sentence_on(at(12, 13, 38), today), "at 13:38");
        assert_eq!(
            moment_in_sentence_on(at(11, 17, 5), today),
            "yesterday at 17:05"
        );
        assert_eq!(
            moment_in_sentence_on(at(8, 9, 12), today),
            "on 8 Nov at 09:12"
        );
        assert_eq!(
            moment_in_sentence_on(last_year, today),
            "on 8 Nov 2025 at 09:12"
        );
    }

    #[test]
    fn a_count_start_gives_the_time_today_and_the_day_before() {
        let today = at(12, 13, 40).date();
        let last_year = civil::date(2025, 12, 20).at(9, 12, 0, 0);

        assert_eq!(count_start_on(at(12, 0, 5), today), "today at 00:05");
        assert_eq!(count_start_on(at(11, 23, 59), today), "11 Nov");
        assert_eq!(count_start_on(at(1, 9, 0), today), "1 Nov");
        assert_eq!(count_start_on(last_year, today), "20 Dec 2025");
    }

    #[test]
    fn a_moment_in_a_sentence_changes_its_day_at_midnight_and_across_a_new_year() {
        let new_year = civil::date(2027, 1, 1);
        let last_minute = civil::date(2026, 12, 31).at(23, 59, 0, 0);
        let two_days_before = civil::date(2026, 12, 30).at(23, 59, 0, 0);

        assert_eq!(
            moment_in_sentence_on(new_year.at(0, 0, 0, 0), new_year),
            "at 00:00"
        );
        assert_eq!(
            moment_in_sentence_on(last_minute, new_year),
            "yesterday at 23:59"
        );
        assert_eq!(
            moment_in_sentence_on(two_days_before, new_year),
            "on 30 Dec 2026 at 23:59"
        );
    }

    #[test]
    fn clock_times_name_the_day_when_it_is_not_today() {
        let now = at(5, 13, 0);

        assert_eq!(clock_time(at(5, 16, 0), now), "at 16:00");
        assert_eq!(clock_time(at(9, 9, 0), now), "Monday at 09:00");
        assert_eq!(clock_time(at(20, 9, 30), now), "20 Nov at 09:30");
    }

    #[test]
    fn ago_reads_in_minutes_hours_then_days() {
        let now = at(5, 13, 0);
        let minutes = |count: u64| Duration::from_secs(count * 60);

        let ago = |words: &str| Past::Ago(words.to_owned());

        assert_eq!(past_between(at(5, 12, 59), now, minutes(0)), Past::Now);
        assert_eq!(
            past_between(at(5, 12, 55), now, minutes(5)),
            ago("5 min ago")
        );
        assert_eq!(
            past_between(at(5, 10, 0), now, minutes(180)),
            ago("3 h ago")
        );
        assert_eq!(
            past_between(at(4, 22, 0), now, minutes(900)),
            ago("yesterday")
        );
        assert_eq!(
            past_between(at(1, 9, 0), now, minutes(6000)),
            ago("4 days ago")
        );
        assert_eq!(
            past_between(at(1, 9, 0), at(20, 9, 0), minutes(27_360)),
            Past::Date("1 Nov".to_owned())
        );
    }

    #[test]
    fn ago_in_a_sentence_puts_on_before_a_date() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let before =
            |seconds: u64| Timestamp::from_system_time(now - Duration::from_secs(seconds)).unwrap();

        assert_eq!(ago_in_sentence(before(10), now), "just now");
        assert_eq!(ago_in_sentence(before(300), now), "5 min ago");
        assert!(ago_in_sentence(before(30 * 86_400), now).starts_with("on "));
    }

    #[test]
    fn a_reset_that_passed_reads_in_the_past() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let passed = Timestamp::from_system_time(now - Duration::from_secs(5 * 86_400)).unwrap();
        let coming = Timestamp::from_system_time(now + Duration::from_secs(3 * 86_400)).unwrap();

        assert!(reset_time(passed, now).is_some_and(|text| text.starts_with("Reset ")));
        assert!(reset_time(coming, now).is_some_and(|text| text.starts_with("Resets ")));
    }

    #[test]
    fn a_short_reset_counts_down_within_a_day_then_names_the_day() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let within = |seconds: u64| {
            let moment = Timestamp::from_system_time(now + Duration::from_secs(seconds)).unwrap();
            reset_short(moment, now)
        };
        let far = Timestamp::from_system_time(now + Duration::from_secs(30 * 86_400)).unwrap();
        let far_day = local(far).unwrap().day();
        let passed = Timestamp::from_system_time(now - Duration::from_secs(5)).unwrap();

        assert_eq!(
            within(2 * 3600 + 10 * 60 + 40).as_deref(),
            Some("2 h 10 min")
        );
        assert_eq!(within(40).as_deref(), Some("40 s"));
        assert!(within(3 * 86_400).unwrap().contains(':'));
        assert!(
            within(30 * 86_400)
                .unwrap()
                .starts_with(&format!("{far_day} "))
        );
        assert_eq!(reset_short(passed, now), None);
    }

    #[test]
    fn a_moment_past_the_calendar_reads_without_failing() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let far = Timestamp::from_unix_millis(u64::MAX);
        let last_second = u64::try_from(jiff::Timestamp::MAX.as_second()).unwrap() * 1000;

        assert_eq!(reset_time(far, now), None);
        assert_eq!(ago(far, now), "now");
        assert!(
            reset_time(Timestamp::from_unix_millis(last_second), now)
                .is_some_and(|text| text.starts_with("Resets"))
        );
    }

    /// jiff's calendar ends in the year 9999, so a later moment has no local time.
    #[test]
    fn a_moment_after_the_year_9999_reads_as_unknown() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let last = u64::try_from(jiff::Timestamp::MAX.as_millisecond()).unwrap();
        let after = Timestamp::from_unix_millis(last + 1);

        assert_eq!(time_of_day(after), None);
        assert_eq!(time_to_minute(after), None);
        assert_eq!(full_time(after), None);
        assert_eq!(message_time(after, local_day(now)), None);
        assert_eq!(reset_time(after, now), None);
        assert_eq!(ago(after, now), "now");
    }

    #[test]
    fn a_clock_after_the_year_9999_reads_as_its_last_day() {
        let far = SystemTime::UNIX_EPOCH + Duration::from_secs(400_000_000_000);

        assert_eq!(local_day(far).year(), 9999);
    }

    #[test]
    fn the_largest_token_count_reads_without_overflow() {
        assert_eq!(tokens(u64::MAX), "18446744073709M");
    }

    #[test]
    fn counts_agree_with_their_noun() {
        assert_eq!(count(1, "file", "files"), "1 file");
        assert_eq!(count(3, "file", "files"), "3 files");
    }

    #[test]
    fn a_scheduled_time_reads_as_short_as_its_distance_allows() {
        let now = at(10, 14, 52);

        assert_eq!(scheduled_time_on(at(10, 17, 0), now), "17:00");
        assert_eq!(scheduled_time_on(at(11, 8, 0), now), "Wed 08:00");
        assert_eq!(scheduled_time_on(at(16, 8, 0), now), "Mon 08:00");
        assert_eq!(scheduled_time_on(at(17, 8, 0), now), "17 Nov 08:00");
    }

    #[test]
    fn the_time_until_a_moment_reads_in_minutes_hours_or_days() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let after =
            |seconds: u64| Timestamp::from_system_time(now + Duration::from_secs(seconds)).unwrap();

        assert_eq!(time_until(after(0), now), NOW);
        assert_eq!(time_until(after(30), now), "in less than a minute");
        assert_eq!(time_until(after(12 * 60 + 40), now), "in 12 min");
        assert_eq!(
            time_until(after(3 * 3600 + 8 * 60 + 5), now),
            "in 3 h 8 min"
        );
        assert_eq!(time_until(after(2 * 86_400 + 3600), now), "in 2 days");
        assert_eq!(
            time_until(Timestamp::from_unix_millis(0), now),
            NOW,
            "a moment that passed"
        );
    }
}
