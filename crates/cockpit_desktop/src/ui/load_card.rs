//! The header's Load chip, and its card: the server's CPU, memory and load average, each agent's
//! share and turn, what the other processes use, and the idle sessions to stop. The selected
//! agent's line unfolds on its `claude` and its heaviest commands. Both read the load's own
//! signal, so a new sample renders them and nothing else.

use std::time::SystemTime;

use cockpit_app::format;
use cockpit_app::machine::MachineId;
use cockpit_app::state::machine_load::{self, AgentLine, IdleAgent, LoadLevel, LoadView, TurnPill};
use cockpit_app::state::{AppState, Popover, stop_session, usage_words};
use cockpit_protocol::{AgentId, AgentLoad, MachineLoad};
use dioxus::prelude::*;

use crate::connection::Cockpit;
use crate::ui::field_help::HelpMark;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::presence::use_presence;
use crate::ui::stop_button::StopButton;

/// The class of a value the daemon could not give.
const UNKNOWN_CLASS: &str = "load-unknown";

#[component]
pub fn LoadChip(open: bool, machine: MachineId) -> Element {
    let cockpit: Cockpit = use_context();
    let shown = cockpit.load.read();
    let value = usage_words::load_text(shown.of(machine));
    let (short, class, label) = match shown.of(machine) {
        LoadView::Known(load) => {
            let percent = machine_load::cpu_percent(&load.server);
            let class = LoadLevel::from_percent(percent).class();
            let label = format!("Load: the server's CPU is {percent}% busy");
            (value.clone(), class, label)
        }
        LoadView::Waiting => (value.clone(), UNKNOWN_CLASS, "Load: measuring".to_owned()),
        LoadView::Unknown(_) => ("?".to_owned(), UNKNOWN_CLASS, "Load unknown".to_owned()),
    };
    rsx! {
        button {
            class: if open { "chip open" } else { "chip" },
            aria_expanded: open,
            aria_label: "{label}",
            onclick: move |_| cockpit.update(|state| state.ui.toggle_popover(Popover::Load)),
            span { class: "chip-full",
                span { span { class: "chip-key", "Load" } " " span { class: "load-value {class}", "{value}" } }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            span { class: "chip-compact load-value {class}", "{short}" }
        }
    }
}

#[component]
pub fn LoadCard(machine: MachineId) -> Element {
    let cockpit: Cockpit = use_context();
    let shown = cockpit.load.read();
    let state = cockpit.state.read();
    let body = match shown.of(machine) {
        LoadView::Known(load) => known_load(cockpit, machine, load, &state),
        LoadView::Waiting => rsx! {
            div { class: "card-section",
                span { class: "section-title loading-note",
                    "Server"
                    span { class: "spinner", role: "status", aria_label: "Measuring the load" }
                }
                for width in ["160px", "120px", "140px"] {
                    div { class: "load-line", aria_hidden: true,
                        span { class: "skeleton skeleton-line", style: "width: 54px" }
                        span { class: "skeleton", style: "height: 6px" }
                        span { class: "skeleton skeleton-line", style: "width: {width}" }
                    }
                }
            }
        },
        LoadView::Unknown(code) => rsx! {
            div { class: "card-section",
                span { class: "section-title", "Load unknown" }
                span { class: "muted small", {machine_load::unknown_note(*code)} }
            }
        },
    };
    rsx! {
        div { class: "popover load-card", {body} }
    }
}

fn known_load(
    cockpit: Cockpit,
    machine: MachineId,
    load: &MachineLoad,
    state: &AppState,
) -> Element {
    let server = &load.server;
    let cores = f64::from(server.cores);
    let cpu_percent = machine_load::cpu_percent(server);
    let cpu = format!("{:.0} / {} cores", server.cpu.get(), server.cores);
    let memory_percent = machine_load::memory_percent(server);
    let memory = format::memory_of(server.memory_used_bytes, server.memory_total_bytes);
    // Windows has no load average.
    let average = server.load_average.map(|average| {
        let percent = machine_load::percent_of(average.one_minute, cores);
        let text = format!(
            "{:.1}, {:.1}, {:.1}",
            average.one_minute, average.five_minutes, average.fifteen_minutes
        );
        (percent, text)
    });
    let now = SystemTime::now();
    let lines = machine_load::agent_lines(load, state, now);
    let unfolded = state.ui.idle_agents_unfolded;
    let others_percent = machine_load::share_of_server(load.others.cpu, server);
    let others_class = LoadLevel::from_percent(others_percent).class();
    let others_cores = format::cores(load.others.cpu);
    let others_memory = format::memory(load.others.memory_bytes);
    let idle = machine_load::idle_summary(load, state, now);
    rsx! {
        div { class: "card-section",
            span { class: "section-title", "Server" }
            LoadBar { label: "CPU", percent: cpu_percent, value: cpu }
            LoadBar { label: "Memory", percent: memory_percent, value: memory }
            if let Some((percent, value)) = average {
                LoadBar { label: "Load avg", percent, value, title: "Over 1, 5 and 15 minutes" }
            }
        }
        div { class: "card-divider" }
        div { class: "card-section",
            span { class: "section-title", "Your agents" }
            if lines.is_empty() {
                span { class: "muted small", "No agent runs a process." }
            }
            div { class: "load-agents",
                for line in lines {
                    {agent_line(cockpit, line, unfolded, load, state)}
                }
            }
        }
        div { class: "card-divider" }
        div { class: "card-section",
            span { class: "section-title", "Other processes on the server" }
            div { class: "load-row",
                span { class: "load-row-title muted", title: "Other users, services, and your processes outside this daemon", "Everything else" }
                span {}
                div { class: "bar small", div { class: "bar-fill {others_class}", style: "width: {others_percent}%" } }
                span { class: "load-figure", "{others_cores} cores" }
                span { class: "load-figure", "{others_memory}" }
            }
        }
        if let Some(idle) = idle {
            div { class: "card-divider" }
            div { class: "load-foot",
                span { class: "muted small",
                    {format::count(idle.count, "idle session", "idle sessions")}
                    ": {format::cores(idle.cpu)} cores, {format::memory(idle.memory_bytes)}"
                }
                StopButton {
                    label: "Stop the idle sessions…",
                    title: "Pick the idle sessions to stop",
                    onclick: move |_| open_stop_idle(cockpit, machine),
                }
            }
        }
    }
}

fn open_stop_idle(cockpit: Cockpit, machine: MachineId) {
    let shown = cockpit.load.read();
    let LoadView::Known(load) = shown.of(machine) else {
        return;
    };
    cockpit.update(|state| stop_session::open_stop_idle(state, machine, load, SystemTime::now()));
}

/// An agent's line, unfolded on its own process while selected, or the line of the idle agents,
/// which `unfolded` lists under it.
fn agent_line(
    cockpit: Cockpit,
    line: AgentLine,
    unfolded: bool,
    load: &MachineLoad,
    state: &AppState,
) -> Element {
    match line {
        AgentLine::Agent {
            agent,
            title,
            cpu,
            memory_bytes,
            bar_percent,
            heavy,
            selected,
            unfolded,
            pill,
        } => {
            let fill = if heavy {
                LoadLevel::Busy.class()
            } else {
                LoadLevel::Normal.class()
            };
            let cores = format::cores(cpu);
            let memory = format::memory(memory_bytes);
            let detail = unfolded
                .then(|| detail_of(load, state, agent, pill))
                .flatten();
            let open = detail.is_some();
            let class = match (selected, open) {
                (true, true) => "load-row load-agent selected open",
                (true, false) => "load-row load-agent selected",
                (false, _) => "load-row load-agent",
            };
            let process = cockpit.product(agent).process();
            let action = match (selected, open) {
                (true, true) => "Fold",
                (true, false) => "Unfold",
                (false, _) => "Open",
            };
            rsx! {
                div { key: "{agent.get()}", class: "load-agent-group",
                    button {
                        class,
                        aria_current: selected,
                        aria_expanded: selected.then_some(open),
                        title: "{action} {title}",
                        onclick: move |_| select(cockpit, agent),
                        span { class: "load-row-title load-agent-title",
                            span { class: "load-chevron", Icon { kind: IconKind::ChevronRight, size: 12 } }
                            span { class: "load-agent-name", "{title}" }
                        }
                        if let Some(pill) = pill {
                            span {
                                class: pill.class(),
                                title: pill.is_busy_idle().then(|| format!("Idle, yet its {process} keeps using CPU")),
                                {pill.text()}
                            }
                        } else {
                            span {}
                        }
                        div { class: "bar small", div { class: "bar-fill {fill}", style: "width: {bar_percent}%" } }
                        span { class: "load-figure", "{cores} cores" }
                        span { class: "load-figure", "{memory}" }
                    }
                    AgentDetail { detail }
                }
            }
        }
        AgentLine::Idle {
            memory_bytes,
            agents,
        } => {
            let count = agents.len();
            let memory = format::memory(memory_bytes);
            // A fixed key keeps the list mounted when the count changes. Agents' keys are numbers,
            // so it matches none.
            let key = "idle";
            rsx! {
                div { key: "{key}", class: "load-idle-group",
                    button {
                        class: if unfolded { "load-row load-agent load-idle open" } else { "load-row load-agent load-idle" },
                        aria_expanded: unfolded,
                        title: if unfolded { "Fold the idle agents" } else { "List the idle agents" },
                        onclick: move |_| cockpit.update(|state| {
                            state.ui.idle_agents_unfolded = !state.ui.idle_agents_unfolded;
                        }),
                        span { class: "load-row-title muted load-idle-title",
                            span { class: "load-chevron", Icon { kind: IconKind::ChevronRight, size: 12 } }
                            "{count} idle agents"
                        }
                        span {}
                        div { class: "bar small" }
                        span { class: "load-figure", "0.0 cores" }
                        span { class: "load-figure", "{memory}" }
                    }
                    IdleAgents { agents: unfolded.then_some(agents) }
                }
            }
        }
    }
}

/// The idle agents, under their line: each opens on a click. The list folds open and shut, and
/// scrolls past a few agents. A list open as the card opens draws at once.
#[component]
fn IdleAgents(agents: Option<Vec<IdleAgent>>) -> Element {
    let cockpit: Cockpit = use_context();
    let open_at_mount = use_hook(|| agents.is_some());
    let Some(shown) = use_presence(agents) else {
        return rsx! {};
    };
    let class = match (shown.leaving, open_at_mount && shown.opening == 1) {
        (true, _) => "load-idle-fold leaving",
        (false, true) => "load-idle-fold instant",
        (false, false) => "load-idle-fold",
    };
    rsx! {
        div { class, inert: shown.leaving.then_some(true),
            div { class: "load-idle-clip",
                div { class: "load-idle-list scroll",
                    for idle in shown.value {
                        button {
                            key: "{idle.agent.get()}",
                            class: "load-row load-agent",
                            title: "Open {idle.title}",
                            onclick: move |_| select(cockpit, idle.agent),
                            span { class: "load-row-title", "{idle.title}" }
                            span {}
                            div { class: "bar small" }
                            span { class: "load-figure", "0.0 cores" }
                            span { class: "load-figure", "{format::memory(idle.memory_bytes)}" }
                        }
                    }
                }
            }
        }
    }
}

fn select(cockpit: Cockpit, agent: AgentId) {
    cockpit.update(|state| machine_load::select_from_card(state, agent));
}

/// What the unfolded line of an agent shows.
#[derive(Debug, Clone, PartialEq)]
struct Detail {
    measured: AgentLoad,
    facts: Vec<String>,
    busy_idle: bool,
    /// Its process ended since the sample: the agent waits for Resume.
    ended: bool,
}

fn detail_of(
    load: &MachineLoad,
    state: &AppState,
    agent: AgentId,
    pill: Option<TurnPill>,
) -> Option<Detail> {
    let measured = load.agents.iter().find(|found| found.agent == agent)?;
    let summary = &state.agents.get(&agent)?.summary;
    Some(Detail {
        measured: measured.clone(),
        facts: machine_load::harness_facts(summary, measured.harness),
        busy_idle: pill.is_some_and(TurnPill::is_busy_idle),
        ended: !stop_session::can_stop(summary),
    })
}

/// The selected agent's own process, its heaviest commands each with a stop button, and the stop of
/// its session. It folds open and shut under the agent's line.
#[component]
fn AgentDetail(detail: Option<Detail>) -> Element {
    let cockpit: Cockpit = use_context();
    let Some(shown) = use_presence(detail) else {
        return rsx! {};
    };
    let Detail {
        measured,
        facts,
        busy_idle,
        ended,
    } = shown.value;
    let agent = measured.agent;
    let has_facts = !facts.is_empty();
    let facts = facts.join("\n");
    let product = cockpit.product(agent);
    let process = product.process();
    let listed = measured.heaviest.len();
    let cut_from = machine_load::processes_when_cut(&measured);
    rsx! {
        div {
            class: if shown.leaving { "load-idle-fold leaving" } else { "load-idle-fold" },
            inert: shown.leaving.then_some(true),
            div { class: "load-idle-clip",
                div { class: "load-detail",
                    div {
                        class: "load-command load-own-process",
                        title: has_facts.then_some(facts),
                        span { class: "load-command-line",
                            "{product.name()}"
                            if has_facts {
                                HelpMark {}
                            }
                            if busy_idle {
                                span { class: "load-busy-idle", "busy while idle" }
                            }
                        }
                        if let Some(load) = measured.harness {
                            span { class: "load-figure", "{format::cores(load.cpu)} cores" }
                            span { class: "load-figure", "{format::memory(load.memory_bytes)}" }
                        }
                    }
                    div { class: "load-detail-title",
                        if measured.heaviest.is_empty() {
                            "No other process running"
                        } else if let Some(count) = cut_from {
                            "Top processes"
                            span { class: "load-detail-count", "{listed} of {count}" }
                        } else {
                            "Processes"
                        }
                    }
                    for command in measured.heaviest {
                        div { key: "{command.pid.get()}", class: "load-command",
                            span { class: "load-command-line mono", title: "{command.command}", "{command.command}" }
                            span { class: "load-figure", "{format::cores(command.cpu)} cores" }
                            span { class: "load-figure", "{format::memory(command.memory_bytes)}" }
                            StopButton {
                                aria_label: "Stop {command.command}",
                                title: "Stop this command (SIGTERM to process {command.pid.get()})",
                                onclick: move |_| cockpit.change(|_| machine_load::stop_process(agent, command.pid)),
                            }
                        }
                    }
                    div { class: "load-detail-actions",
                        if ended {
                            span { class: "muted small", title: "Resume brings it back.", "Its session ended" }
                        } else {
                            StopButton {
                                label: "Stop the session",
                                title: "Ends its {process} and its commands. Resume brings it back.",
                                onclick: move |_| cockpit.change(|state| stop_session::request_stop(state, agent)),
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A line of the server section: its label, a bar colored by how full it is, and the figures.
#[component]
fn LoadBar(
    label: &'static str,
    percent: u8,
    value: String,
    #[props(default)] title: Option<&'static str>,
) -> Element {
    let class = LoadLevel::from_percent(percent).class();
    rsx! {
        div { class: "load-line", title,
            span { class: "load-label", "{label}" }
            div { class: "bar", div { class: "bar-fill {class}", style: "width: {percent}%" } }
            span { class: "load-figure mono", "{value}" }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_session_stop_sits_at_the_right_of_its_row() {
        use crate::style::STYLESHEET;

        // The row spreads its children apart, so its only child, the Stop, would sit at its left.
        let rule: Vec<&str> = STYLESHEET
            .split_once(".load-detail-actions .stop-button {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .map(|(body, _)| body.lines().map(str::trim).collect())
            .unwrap_or_default();

        assert!(
            rule.contains(&"margin-left: auto;"),
            "the session's Stop rule is {rule:?}"
        );
    }
}
