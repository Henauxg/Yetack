//! The performance info: a box at the bottom right that times each switch of agent, and shows
//! what holds the window's thread. "Performance info" in the slash palette turns it on and off.
//!
//! - `+N ms` lines count from the last switch.
//! - The top line sums the last second: daemon events applied, chat rebuilds and chat renders,
//!   with the time each took.
//! - The second line names the agents whose transcripts hold the most items.
//! - "app thread blocked": the app's own code (state updates, renders) held the window's thread.
//! - "page frame took": the web page's layout and paint held one frame.
//! - A switch whose first rows took over half a second to paint stays pinned at the top, in amber.

use std::cmp::Reverse;
use std::time::{Duration, Instant};

use cockpit_app::perf;
use cockpit_app::state::AppState;
use dioxus::prelude::*;

use crate::connection::Cockpit;

/// The longest gap between two ticks of the box's timer that is not a stall.
const STALL: Duration = Duration::from_millis(120);
const TICK: Duration = Duration::from_millis(40);
/// The agents the box names, by the items they hold.
const NAMED_AGENTS: usize = 3;

/// How far the chat of the agent switched to got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatStage {
    /// The chat drew its first rows.
    First,
    /// The chat drew the rows it opens with.
    Opened,
}

/// The chat drew `drawn` of its `rows` rows, at `stage`. The next painted frame shows too.
pub fn chat_drawn(drawn: usize, rows: usize, stage: ChatStage) {
    if !perf::is_on() {
        return;
    }
    match stage {
        ChatStage::First => perf::note(format_args!("chat: first {drawn} of {rows} rows drawn")),
        ChatStage::Opened => perf::note(format_args!(
            "chat: {drawn} of {rows} rows drawn, the rest on a scroll up"
        )),
    }
    spawn(async move {
        let mut painted = document::eval(
            "await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); return 0;",
        );
        let _ = painted.recv::<f64>().await;
        let _ = painted.await;
        match stage {
            ChatStage::First => {
                perf::note("chat: first rows painted");
                perf::first_painted();
            }
            ChatStage::Opened => perf::note("chat: its rows painted"),
        }
    });
}

/// The agents whose transcripts hold the most items, and the total.
fn held(state: &AppState) -> String {
    let mut agents: Vec<(usize, &str)> = state
        .agents
        .values()
        .map(|entry| {
            (
                entry.transcript.items().count(),
                entry.summary.title.as_str(),
            )
        })
        .collect();
    let total: usize = agents.iter().map(|(count, _)| count).sum();
    agents.sort_by_key(|(count, _)| Reverse(*count));
    let named: Vec<String> = agents
        .iter()
        .take(NAMED_AGENTS)
        .map(|(count, title)| format!("{title} {count}"))
        .collect();
    format!(
        "items held: {} ({} agents, {total} items)",
        named.join(", "),
        agents.len()
    )
}

/// Reports the frames of the page that take long, while the box shows.
const PAGE_MONITOR: &str = r#"
window.yetackPerf = true;
let last = performance.now();
// A hidden page draws no frame: the first one after it is no long frame.
const shown = () => {
    last = performance.now();
};
document.addEventListener("visibilitychange", shown);
function frame(now) {
    if (!window.yetackPerf) {
        document.removeEventListener("visibilitychange", shown);
        return;
    }
    const gap = now - last;
    last = now;
    if (gap > 120 && !document.hidden) dioxus.send(gap);
    requestAnimationFrame(frame);
}
requestAnimationFrame(frame);
await new Promise(() => {});
"#;

/// The box, in the bottom right corner, above everything, and blind to the pointer.
#[component]
pub fn PerfBox() -> Element {
    let cockpit: Cockpit = use_context();
    let mut lines = use_signal(Vec::<String>::new);
    let mut pinned = use_signal(Vec::<Vec<String>>::new);
    let mut rates = use_signal(String::new);
    let mut holding = use_signal(String::new);
    use_future(move || async move {
        let mut seen = u64::MAX;
        let mut last = Instant::now();
        let mut second = Instant::now();
        loop {
            tokio::time::sleep(TICK).await;
            let gap = last.elapsed();
            last = Instant::now();
            if gap > STALL + TICK {
                perf::note(format_args!(
                    "app thread blocked {} ms",
                    gap.saturating_sub(TICK).as_millis()
                ));
            }
            if second.elapsed() >= Duration::from_secs(1) {
                second = Instant::now();
                rates.set(perf::take_rates());
                holding.set(held(&cockpit.state.peek()));
            }
            let version = perf::log_version();
            if version != seen {
                seen = version;
                if let Some(log) = perf::log_lines() {
                    lines.set(log.lines);
                    pinned.set(log.pinned);
                }
            }
        }
    });
    use_hook(|| {
        spawn(async {
            let mut monitor = document::eval(PAGE_MONITOR);
            while let Ok(gap) = monitor.recv::<f64>().await {
                perf::note(format_args!("page frame took {gap:.0} ms"));
            }
        });
    });
    use_drop(|| {
        document::eval("window.yetackPerf = false;");
    });
    rsx! {
        div { class: "perf-box", aria_hidden: true,
            for (index, switch) in pinned().iter().enumerate() {
                div { key: "pinned-{index}", class: "perf-pinned",
                    div { "slow switch:" }
                    for (line_index, line) in switch.iter().enumerate() {
                        div { key: "{line_index}", "{line}" }
                    }
                }
            }
            div { class: "perf-rates", "{rates}" }
            div { class: "perf-rates", "{holding}" }
            for (index, line) in lines().iter().enumerate() {
                div { key: "{index}", "{line}" }
            }
        }
    }
}
