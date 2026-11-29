//! The measures the performance info shows: a log that times each switch of agent, and counts of
//! the work that holds the window's thread. The window's box draws them. Off, each hook returns at
//! once.

use std::collections::VecDeque;
use std::fmt::Display;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use cockpit_client::RequestError;
use cockpit_protocol::{Method, ResponseBody};

use crate::format;

/// The lines the box keeps, newest last.
const KEPT_LINES: usize = 26;
/// A request slower than this shows, whatever it asks.
const SLOW_REQUEST: Duration = Duration::from_millis(300);
/// A switch slower than this to paint stays pinned.
const SLOW_SWITCH: Duration = Duration::from_millis(500);
const PINNED_SWITCHES: usize = 2;
const PINNED_LINES: usize = 12;

struct Log {
    switched: Option<Instant>,
    lines: VecDeque<String>,
    /// The lines since the last switch.
    switch: Vec<String>,
    painted: bool,
    pinned: VecDeque<Vec<String>>,
}

impl Log {
    const fn new() -> Self {
        Self {
            switched: None,
            lines: VecDeque::new(),
            switch: Vec::new(),
            painted: false,
            pinned: VecDeque::new(),
        }
    }
}

static LOG: Mutex<Log> = Mutex::new(Log::new());
static ON: AtomicBool = AtomicBool::new(false);
static VERSION: AtomicU64 = AtomicU64::new(0);
static EVENTS: AtomicU64 = AtomicU64::new(0);
static EVENTS_MICROS: AtomicU64 = AtomicU64::new(0);
static BUILDS: AtomicU64 = AtomicU64::new(0);
static BUILDS_MICROS: AtomicU64 = AtomicU64::new(0);
static RENDERS: AtomicU64 = AtomicU64::new(0);
static RENDERS_MICROS: AtomicU64 = AtomicU64::new(0);

/// Turns the measures on or off. Off, the log and the counts empty.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
    if on {
        return;
    }
    for count in [
        &EVENTS,
        &EVENTS_MICROS,
        &BUILDS,
        &BUILDS_MICROS,
        &RENDERS,
        &RENDERS_MICROS,
    ] {
        count.store(0, Ordering::Relaxed);
    }
    if let Ok(mut log) = LOG.lock() {
        *log = Log::new();
    }
}

pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

fn push(log: &mut Log, line: String) {
    if log.lines.len() >= KEPT_LINES {
        log.lines.pop_front();
    }
    if log.switched.is_some() && log.switch.len() < PINNED_LINES * 3 {
        log.switch.push(line.clone());
    }
    log.lines.push_back(line);
    VERSION.fetch_add(1, Ordering::Relaxed);
}

/// The agent titled `title` was selected.
pub fn switched(title: &str) {
    if !is_on() {
        return;
    }
    if let Ok(mut log) = LOG.lock() {
        log.switched = Some(Instant::now());
        log.switch.clear();
        log.painted = false;
        let clock = format::local_clock(SystemTime::now());
        push(&mut log, format!("---- {clock} switch to {title}"));
    }
}

/// A step, timed from the last switch.
pub fn note(text: impl Display) {
    if !is_on() {
        return;
    }
    if let Ok(mut log) = LOG.lock() {
        let line = match log.switched {
            Some(switched) => format!("+{:>6} ms  {text}", switched.elapsed().as_millis()),
            None => format!("           {text}"),
        };
        push(&mut log, line);
    }
}

/// The connection to the daemon changed, at this clock time.
pub fn connection(text: impl Display) {
    if !is_on() {
        return;
    }
    let clock = format::local_clock(SystemTime::now());
    note(format_args!("{clock} {text}"));
}

/// A request's answer came after `took`. One a switch waits for always shows, with its size;
/// another only when slow.
pub fn answered(method: Method, took: Duration, result: &Result<ResponseBody, RequestError>) {
    if !is_on() {
        return;
    }
    let awaited = matches!(
        method,
        Method::AgentHistory | Method::AgentDetails | Method::AgentReadFile | Method::AgentListDir
    );
    if !awaited && took <= SLOW_REQUEST {
        return;
    }
    let bytes = result
        .as_ref()
        .ok()
        .and_then(|body| serde_json::to_vec(body).ok())
        .map_or(0, |encoded| encoded.len());
    note(format_args!(
        "{method}: answer in {} ms, {} KB",
        took.as_millis(),
        bytes / 1024
    ));
}

/// The time an applied answer held the thread.
pub fn applied(method: impl Display, took: Duration) {
    if took > Duration::from_millis(5) {
        note(format_args!("{method}: applied in {} ms", took.as_millis()));
    }
}

/// A daemon event was applied in `took`.
pub fn event(took: Duration) {
    if !is_on() {
        return;
    }
    EVENTS.fetch_add(1, Ordering::Relaxed);
    EVENTS_MICROS.fetch_add(micros(took), Ordering::Relaxed);
    if took > Duration::from_millis(30) {
        note(format_args!("one event applied in {} ms", took.as_millis()));
    }
}

fn micros(took: Duration) -> u64 {
    u64::try_from(took.as_micros()).unwrap_or(u64::MAX)
}

/// What a [`Timer`] counts.
#[derive(Debug, Clone, Copy)]
pub enum Timed {
    /// The chat built its rows from the state.
    ChatBuild,
    /// The chat's component rendered.
    ChatRender,
}

/// Times one chat build or render, until it drops.
pub struct Timer {
    timed: Timed,
    started: Option<Instant>,
}

impl Timer {
    pub fn start(timed: Timed) -> Self {
        Self {
            timed,
            started: is_on().then(Instant::now),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let Some(started) = self.started else {
            return;
        };
        let (count, total) = match self.timed {
            Timed::ChatBuild => (&BUILDS, &BUILDS_MICROS),
            Timed::ChatRender => (&RENDERS, &RENDERS_MICROS),
        };
        count.fetch_add(1, Ordering::Relaxed);
        total.fetch_add(micros(started.elapsed()), Ordering::Relaxed);
    }
}

/// The first rows of the switch painted: a slow switch stays pinned.
pub fn first_painted() {
    let Ok(mut log) = LOG.lock() else {
        return;
    };
    let slow = log
        .switched
        .is_some_and(|switched| switched.elapsed() > SLOW_SWITCH);
    let first = !log.painted;
    log.painted = true;
    if !first || !slow {
        return;
    }
    let mut kept: Vec<String> = log.switch.clone();
    kept.truncate(PINNED_LINES);
    if log.pinned.len() >= PINNED_SWITCHES {
        log.pinned.pop_front();
    }
    log.pinned.push_back(kept);
    VERSION.fetch_add(1, Ordering::Relaxed);
}

/// The counts of the last second, which this call starts again from 0.
pub fn take_rates() -> String {
    format!(
        "last 1 s: {} events ({} ms), {} chat builds ({} ms), {} chat renders ({} ms)",
        EVENTS.swap(0, Ordering::Relaxed),
        EVENTS_MICROS.swap(0, Ordering::Relaxed) / 1000,
        BUILDS.swap(0, Ordering::Relaxed),
        BUILDS_MICROS.swap(0, Ordering::Relaxed) / 1000,
        RENDERS.swap(0, Ordering::Relaxed),
        RENDERS_MICROS.swap(0, Ordering::Relaxed) / 1000,
    )
}

/// A number that changes each time the log does.
pub fn log_version() -> u64 {
    VERSION.load(Ordering::Relaxed)
}

/// A copy of the log's lines.
pub struct LogLines {
    /// Newest last.
    pub lines: Vec<String>,
    /// The lines of each pinned switch.
    pub pinned: Vec<Vec<String>>,
}

pub fn log_lines() -> Option<LogLines> {
    let log = LOG.lock().ok()?;
    Some(LogLines {
        lines: log.lines.iter().cloned().collect(),
        pinned: log.pinned.iter().cloned().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_the_box_off_empties_its_counts() {
        set_on(true);
        event(Duration::from_millis(2));
        drop(Timer::start(Timed::ChatBuild));
        let counted = EVENTS.load(Ordering::Relaxed);

        set_on(false);

        assert!(counted >= 1);
        assert_eq!(
            [
                EVENTS.load(Ordering::Relaxed),
                BUILDS.load(Ordering::Relaxed)
            ],
            [0, 0]
        );
    }
}
