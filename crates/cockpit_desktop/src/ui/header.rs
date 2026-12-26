//! The center header: the agent's title, status and folder, the usage chip, the load chip and the
//! files chip, which opens the files pane on the agent's changes. It stays on one line; when
//! narrow, the title shortens, then the chips shrink to icons. After the folder, a note says when
//! the agent's Claude Code is newer than the tested one.

use std::time::SystemTime;

use cockpit_app::keymap::Command;
use cockpit_app::machine::MachineId;
use cockpit_app::state::file_tree::LineTotals;
use cockpit_app::state::product::Product;
use cockpit_app::state::profiles::{self, Billing, PlanChip};
use cockpit_app::state::usage_words::{self, PlanWords};
use cockpit_app::state::{
    Loadable, MachineState, Popover, TitlePlace, actions, agent_badge, claude_code_version,
    file_tree, git, harnesses, profile_cards, terminals, title_emoji, turn_end,
};
use cockpit_app::{format, path_style};
use cockpit_protocol::{
    AgentId, ContextUsage, MAX_TITLE_CHARS, RateLimitStatus, Timestamp, UsageWindow, WindowUsage,
};
use dioxus::prelude::*;
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::agent_schedules::{RunOfChip, SchedulesChip};
use crate::ui::branch_card::CardHover;
use crate::ui::emoji_picker::EmojiPicker;
use crate::ui::harness_tile::HarnessTile;
use crate::ui::icons::{Icon, IconKind};
use crate::ui::load_card::{LoadCard, LoadChip};
use crate::ui::notification_levels::AgentNotificationTag;
use crate::ui::presence::{Presence, use_presence};
use crate::ui::profiles::{
    PlanProfiles, ProfileDot, ProfileTag, RefreshChip, RefreshFailure, SpendLines,
};

const AT_LIMIT_PERCENT: u8 = 100;

/// How far below the pointer the header's branch card opens, in pixels: under the header's line.
const BRANCH_CARD_DROP: u16 = 10;

/// How close a plan window is to its limit, which colors its bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowLevel {
    Normal,
    CloseToLimit,
    AtLimit,
}

impl WindowLevel {
    /// From 80 %, or when the program warns, the window is close to its limit; at 100 %, or when
    /// the program refuses, it is at its limit. A window that [`profiles::has_reset`] is neither.
    fn new(usage: &WindowUsage, now: SystemTime) -> Self {
        if profiles::has_reset(usage, now) {
            return Self::Normal;
        }
        let percent = usage.utilization.map(format::percent).unwrap_or(0);
        match usage.status {
            RateLimitStatus::Rejected => Self::AtLimit,
            _ if percent >= AT_LIMIT_PERCENT => Self::AtLimit,
            RateLimitStatus::AllowedWarning => Self::CloseToLimit,
            _ if percent >= format::CLOSE_TO_LIMIT_PERCENT => Self::CloseToLimit,
            RateLimitStatus::Allowed => Self::Normal,
        }
    }

    fn bar_class(self) -> &'static str {
        match self {
            Self::Normal => "bar-fill accent",
            Self::CloseToLimit => "bar-fill warning",
            Self::AtLimit => "bar-fill rejected",
        }
    }
}

/// A part of the context, by the name Claude Code gives it. Each part keeps its color whatever
/// parts the agent reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr, VariantArray)]
#[strum(ascii_case_insensitive)]
enum ContextPart {
    #[strum(serialize = "System prompt")]
    SystemPrompt,
    #[strum(serialize = "System tools")]
    SystemTools,
    #[strum(serialize = "MCP tools")]
    McpTools,
    #[strum(serialize = "MCP server instructions")]
    McpServerInstructions,
    #[strum(serialize = "Custom agents")]
    CustomAgents,
    #[strum(serialize = "Memory files")]
    MemoryFiles,
    #[strum(serialize = "Skills")]
    Skills,
    #[strum(serialize = "Messages")]
    Messages,
    #[strum(serialize = "Autocompact buffer")]
    AutocompactBuffer,
    #[strum(serialize = "Free space")]
    FreeSpace,
}

impl ContextPart {
    /// The class that colors the part in the bar and the legend.
    fn class(self) -> &'static str {
        match self {
            Self::SystemPrompt => "context-system-prompt",
            Self::SystemTools => "context-system-tools",
            Self::McpTools => "context-mcp-tools",
            Self::McpServerInstructions => "context-mcp-instructions",
            Self::CustomAgents => "context-custom-agents",
            Self::MemoryFiles => "context-memory-files",
            Self::Skills => "context-skills",
            Self::Messages => "context-messages",
            Self::AutocompactBuffer => "context-autocompact",
            Self::FreeSpace => "context-free",
        }
    }
}

/// The class of a part Claude Code names in a way this app does not know: a neutral grey.
const OTHER_PART_CLASS: &str = "context-other";

fn part_class(name: &str) -> &'static str {
    name.parse::<ContextPart>()
        .map_or(OTHER_PART_CLASS, ContextPart::class)
}

/// The circumferences of the narrow usage icon's rings.
const OUTER_RING: f64 = 62.83;
const INNER_RING: f64 = 31.42;

/// The time, for a component that should draw again once a minute rather than on each tick.
fn use_minute() -> SystemTime {
    let Clock(clock) = use_context::<Clock>();
    let minute = use_memo(move || {
        clock()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() / 60)
    });
    minute();
    *clock.peek()
}

#[component]
pub fn Header() -> Element {
    let cockpit: Cockpit = use_context();
    let hover: CardHover = use_context();
    // The plan chip leaves a window out once it resets.
    let now = use_minute();
    let state = cockpit.state.read();
    let Some(entry) = state.selected() else {
        return rsx! {
            header { class: "center-header",
                div { class: "header-title",
                    h1 { "No agent" }
                    span { class: "header-folder", "{state.prefs.keys.shown(Command::NewAgent)} starts one." }
                }
            }
        };
    };
    let agent = entry.id();
    let summary = &entry.summary;
    let status_class = format::agent_status_class(summary);
    let status_label = format::agent_status_label(summary);
    let profile = summary.profile;
    let machine = MachineId::of(agent);
    let profile_label = profiles::label(&state, machine, profile);
    let logo = agent_badge::shows_logos(&state).then(|| Product::of_summary(&state, summary));
    let chip = profiles::plan_chip(&state, machine, profile, now);
    let plan = match chip {
        PlanChip::Percent(percent) => percent,
        PlanChip::Console(_)
        | PlanChip::Environment
        | PlanChip::NotSignedIn
        | PlanChip::Provider(_)
        | PlanChip::OwnModels
        | PlanChip::ModelServer => None,
    };
    let context = usage_words::context_percent(entry);
    let files = file_tree::changes(entry);
    let LineTotals { added, removed } = files.totals();
    let usage_open = state.ui.popover == Some(Popover::Usage);
    let load_open = state.ui.popover == Some(Popover::Load);
    let emoji_open = state.ui.popover == Some(Popover::TitleEmoji);
    let (title_emoji, title_rest) = match title_emoji::split(&summary.title) {
        Some((emoji, rest)) => (Some(emoji.to_owned()), rest.to_owned()),
        None => (None, summary.title.clone()),
    };
    let files_open = file_tree::pane_open(&state, agent);
    let terminal_open = terminals::on_screen(&state);
    let plan_text = usage_words::percent_text(plan);
    let context_text = usage_words::percent_text(context);
    let PlanWords {
        key: plan_key,
        value: plan_value,
    } = PlanWords::of(chip);
    let plan_value_class = (chip == PlanChip::NotSignedIn).then_some("warning");
    let plan_words = match chip {
        PlanChip::Percent(_) => format!("plan {plan_text}"),
        PlanChip::Console(Some(spent)) => format!("API {}", format::cost(spent)),
        PlanChip::Console(None) => "API billing".to_owned(),
        PlanChip::Environment => "API key".to_owned(),
        PlanChip::NotSignedIn => "not signed in".to_owned(),
        PlanChip::Provider(route) => format::route_label(route).to_owned(),
        PlanChip::OwnModels => "its own models".to_owned(),
        PlanChip::ModelServer => "a model server".to_owned(),
    };
    let profile_words = profile_label
        .as_ref()
        .map(|label| format!(" of {}", label.name))
        .unwrap_or_default();
    let usage_label = format!("Usage: {plan_words}{profile_words}, context {context_text}");
    let changes_label = if files.changed.is_empty() {
        "Files".to_owned()
    } else {
        format!(
            "Files. Changes: {}, {added} lines added, {removed} removed",
            format::count(files.changed.len(), "file", "files")
        )
    };
    let file_count = files.changed.len();
    let folder = path_style::shown(&summary.folder);
    let branch_words = git::branch_summary(entry).map(|summary| summary.words);
    let title_edit = state
        .ui
        .title_edit
        .as_ref()
        .filter(|edit| edit.agent == agent && edit.place == TitlePlace::Header)
        .map(|edit| (edit.title.clone(), edit.select_all));
    let start_rename = move || {
        cockpit.change_with_drafts(|state, drafts| {
            actions::start_rename(state, drafts, agent);
            Vec::new()
        });
    };
    let toggle_emoji = move || {
        cockpit.update(|state| state.ui.toggle_popover(Popover::TitleEmoji));
    };
    rsx! {
        header { class: "center-header",
            div { class: "header-title",
                div { class: "title-line",
                    if let Some((title, select_all)) = title_edit {
                        input {
                            id: bridge::HEADER_TITLE_FIELD_ID,
                            class: "title-field",
                            r#type: "text",
                            aria_label: "Agent title",
                            // Follows the keyboard alone: a render that lags behind typing would
                            // put an older title back.
                            initial_value: "{title}",
                            maxlength: "{MAX_TITLE_CHARS}",
                            onmounted: move |_| bridge::focus_title_field(bridge::HEADER_TITLE_FIELD_ID, select_all),
                            oninput: move |event: FormEvent| cockpit.type_title(event.value()),
                            onkeydown: move |event: KeyboardEvent| {
                                if event.key() == Key::Enter {
                                    cockpit.change_with_drafts(actions::finish_rename);
                                }
                            },
                            onfocus: move |_| cockpit.title_field_focused(),
                            onblur: move |_| cockpit.title_field_blurred(TitlePlace::Header),
                        }
                    } else {
                        h1 {
                            title: "{summary.title}: click to rename",
                            onclick: move |_| start_rename(),
                            if let Some(emoji) = &title_emoji {
                                span {
                                    class: "title-emoji",
                                    title: "Change the emoji",
                                    onclick: move |event: MouseEvent| {
                                        event.stop_propagation();
                                        toggle_emoji();
                                    },
                                    "{emoji}"
                                }
                            }
                            "{title_rest}"
                        }
                        button {
                            class: "icon-button tiny rename-button",
                            aria_label: "Rename",
                            title: "Rename",
                            onclick: move |_| start_rename(),
                            Icon { kind: IconKind::Pencil, size: 13 }
                        }
                        button {
                            class: if emoji_open { "icon-button tiny rename-button active" } else { "icon-button tiny rename-button" },
                            aria_label: "Set the title's emoji",
                            aria_expanded: emoji_open,
                            title: "Set the title's emoji",
                            onclick: move |_| toggle_emoji(),
                            Icon { kind: IconKind::Smile, size: 13 }
                        }
                    }
                    span { class: "status-pill {status_class}", title: "{status_label}",
                        span { class: "status-dot", aria_hidden: true }
                        span { class: "pill-label", "{status_label}" }
                    }
                    if let Some(program) = logo {
                        span { class: "header-program", title: "{program.name()}",
                            HarnessTile { program }
                            span { class: "visually-hidden", "{program.name()}" }
                        }
                    }
                    if let Some(label) = profile_label.clone() {
                        ProfileTag { label }
                    }
                    SchedulesChip { agent }
                    RunOfChip { agent }
                    AgentNotificationTag { agent }
                }
                span {
                    class: "header-folder",
                    title: match &branch_words {
                        Some(words) => format!("{folder} \u{b7} {words}"),
                        None => folder.to_string(),
                    },
                    "{folder}"
                    if let Some(words) = branch_words.clone() {
                        span {
                            class: "header-branch",
                            // Its card says it: no tooltip over it.
                            title: "",
                            onmouseenter: move |event: MouseEvent| {
                                let point = event.client_coordinates();
                                // Whole pixels are enough to place a card.
                                #[expect(clippy::cast_possible_truncation, reason = "a window's pixels fit in i32")]
                                let (x, y) = (point.x.round() as i32, point.y.round() as i32);
                                hover.enter(cockpit, agent, x, y + i32::from(BRANCH_CARD_DROP));
                            },
                            onmouseleave: move |_| hover.leave(cockpit),
                            span { aria_hidden: true, " · " }
                            "{words}"
                        }
                    }
                    UntestedNote { agent, note: claude_code_version::untested_note(summary) }
                }
                Presence { open: emoji_open,
                    EmojiPicker { agent, current: title_emoji.clone() }
                }
            }
            div { class: "chip-anchor",
                button {
                    class: if usage_open { "chip open" } else { "chip" },
                    aria_expanded: usage_open,
                    aria_label: "{usage_label}",
                    onclick: move |_| cockpit.change(|state| actions::toggle_usage(state, agent)),
                    span { class: "chip-full",
                        if let Some(label) = &profile_label {
                            ProfileDot { color: label.color }
                        }
                        span {
                            span { class: "chip-key", "{plan_key}" }
                            if let Some(value) = plan_value {
                                " "
                                span { class: plan_value_class, "{value}" }
                            }
                        }
                        span { class: "chip-separator", aria_hidden: true }
                        span { span { class: "chip-key", "Context" } " {context_text}" }
                        Icon { kind: IconKind::ChevronDown, size: 12 }
                    }
                    span { class: "chip-compact", dangerous_inner_html: rings(plan, context) }
                }
                Presence { open: usage_open, UsageCard {} }
            }
            div { class: "chip-anchor",
                LoadChip { open: load_open, machine }
                Presence { open: load_open, LoadCard { machine } }
            }
            div { class: "chip-anchor",
                button {
                    class: if files_open { "chip files-chip open" } else { "chip files-chip" },
                    aria_pressed: files_open,
                    aria_label: "{changes_label}",
                    title: "Files ({state.prefs.keys.shown(Command::FilesPane)})",
                    onclick: move |_| cockpit.update(|state| file_tree::toggle_from_changes(state, agent)),
                    Icon { kind: IconKind::Folder, size: 15 }
                    if file_count > 0 {
                        span { class: "chip-full mono",
                            span { class: "added", "+{added}" }
                            " "
                            span { class: "removed", "-{removed}" }
                        }
                        span { class: "chip-compact chip-count", aria_hidden: true, "{file_count}" }
                    }
                }
            }
            div { class: "chip-anchor",
                button {
                    class: if terminal_open { "chip terminal-chip open" } else { "chip terminal-chip" },
                    aria_pressed: terminal_open,
                    aria_label: "Terminal",
                    title: "Terminal ({state.prefs.keys.shown(Command::Terminal)})",
                    onclick: move |_| cockpit.change(terminals::toggle_pane),
                    Icon { kind: IconKind::Terminal, size: 15 }
                }
            }
        }
    }
}

/// After the folder: the agent's Claude Code is newer than the one this release was tested with.
/// The previous agent's note leaves at once on a switch to another agent.
#[component]
fn UntestedNote(agent: AgentId, note: Option<String>) -> Element {
    let Some(shown) = use_presence(note.map(|note| (agent, note))) else {
        return rsx! {};
    };
    let (noted, text) = shown.value;
    if noted != agent {
        return rsx! {};
    }
    rsx! {
        span {
            class: if shown.leaving { "untested-note leaving" } else { "untested-note" },
            inert: shown.leaving.then_some(true),
            title: "{text}",
            span { aria_hidden: true, " · " }
            "{text}"
        }
    }
}

/// The narrow chip: the plan on the outer ring, the agent's context on the inner one.
fn rings(plan: Option<u8>, context: Option<u8>) -> String {
    let outer = f64::from(plan.unwrap_or(0)) / 100.0 * OUTER_RING;
    let inner = f64::from(context.unwrap_or(0)) / 100.0 * INNER_RING;
    format!(
        r##"<svg width="22" height="22" viewBox="0 0 26 26" aria-hidden="true"><circle cx="13" cy="13" r="10" fill="none" stroke="#323232" stroke-width="3"></circle><circle cx="13" cy="13" r="10" fill="none" stroke="#e0e0e0" stroke-width="3" stroke-linecap="round" stroke-dasharray="{outer:.1} {OUTER_RING}" transform="rotate(-90 13 13)"></circle><circle cx="13" cy="13" r="5" fill="none" stroke="#323232" stroke-width="2.5"></circle><circle cx="13" cy="13" r="5" fill="none" stroke="#f9f9f9" stroke-width="2.5" stroke-dasharray="{inner:.1} {INNER_RING}" transform="rotate(-90 13 13)"></circle></svg>"##
    )
}

#[component]
fn UsageCard() -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let now = now();
    let state = cockpit.state.read();
    let Some(entry) = state.selected() else {
        return rsx! {};
    };
    let agent_profile = entry.summary.profile;
    let machine = MachineId::of(entry.id());
    let several = profiles::shows_labels(&state, machine);
    let usage = profiles::plan_usage(&state, machine, agent_profile);
    let windows = profile_cards::plan_windows(&state, machine, agent_profile);
    let updated = usage
        .and_then(profiles::updated_at)
        .map(|moment| format::ago_in_sentence(moment, now));
    let billing = profiles::billing(&state, machine, agent_profile);
    // Before the connection, the plan's windows are unknown, not missing.
    let plan_loading = !state
        .selected_machine_state()
        .is_some_and(MachineState::is_connected);
    let summary = &entry.summary;
    let context_loading = entry.context_loading
        || matches!(entry.details, Loadable::NotRequested | Loadable::Loading);
    let context = entry
        .details
        .loaded()
        .and_then(|details| details.context.clone());
    let context_unknown = context.is_none() && context_loading;
    let context_line = match (&context, summary.context_percent) {
        (Some(context), _) => format!(
            "{} of {}, {}%",
            format::tokens(u64::from(context.tokens)),
            format::tokens(u64::from(context.max_tokens)),
            context.percent
        ),
        (None, Some(percent)) => format!("{percent}%"),
        (None, None) => "Not reported yet".to_owned(),
    };
    let (cache_text, cache_low) = cache_left(summary.cache_expires_at, now);
    let cost = format::cost(summary.cost);
    let turns = summary.turns;
    let program = Product::of_summary(&state, summary).name();
    let cache_timer = harnesses::has_cache_timer(summary.harness);
    let shows_cost = turn_end::shows_cost(&state, entry.id());
    rsx! {
        div { class: if several { "popover usage-card profiles-card" } else { "popover usage-card" },
            if several {
                PlanProfiles { machine, agent_profile }
            } else if billing == Billing::Console {
                div { class: "card-section",
                    span { class: "section-title", "API billing, all agents" }
                    SpendLines { machine, profile: agent_profile }
                }
            } else if billing == Billing::ModelServer {
                div { class: "card-section",
                    span { class: "section-title", "Model server" }
                    span { class: "muted small", {profiles::model_server_note(&state, machine, agent_profile)} }
                }
            } else if billing == Billing::OwnModels {
                div { class: "card-section",
                    span { class: "section-title", "{program}" }
                    span { class: "muted small", "{profiles::OWN_MODELS_NOTE}" }
                }
            } else {
                div { class: "card-section",
                    div { class: "card-row plan-head",
                        span { class: "section-title", "Plan, all agents" }
                        if billing == Billing::Plan {
                            RefreshChip { machine, profile: agent_profile }
                        } else if let Some(updated) = &updated {
                            span { class: "muted small", "Updated {updated}" }
                        }
                    }
                    if billing == Billing::Plan {
                        RefreshFailure { machine, profile: agent_profile }
                    }
                    if windows.is_empty() && plan_loading {
                        for width in ["104px", "92px"] {
                            div { class: "card-row", aria_hidden: true,
                                span { class: "skeleton skeleton-line", style: "width: {width}" }
                                span { class: "skeleton skeleton-line", style: "width: 30px" }
                            }
                            span { class: "skeleton", style: "height: 6px", aria_hidden: true }
                        }
                    } else if windows.is_empty() {
                        span { class: "muted small", "{program} has not reported the plan usage yet." }
                    }
                    for (window, usage) in windows {
                        WindowRow { window, usage, now }
                    }
                }
            }
            div { class: "card-divider" }
            div { class: "card-section",
                span { class: "section-title loading-note",
                    "This agent"
                    if context_loading {
                        span { class: "spinner", role: "status", aria_label: "Loading the context usage" }
                    }
                }
                div { class: "card-row",
                    span { "Context" }
                    if context_unknown {
                        span { class: "skeleton skeleton-line", style: "width: 120px", aria_hidden: true }
                    } else {
                        span { "{context_line}" }
                    }
                }
                if let Some(context) = context {
                    ContextBar { context }
                } else if context_unknown {
                    span { class: "skeleton", style: "height: 8px", aria_hidden: true }
                }
                if cache_timer {
                    div { class: "card-row",
                        span { "Prompt cache" }
                        span { class: if cache_low { "warning" } else { "" }, "{cache_text}" }
                    }
                }
                div { class: "card-row", span { "Turns" } span { "{turns}" } }
                if shows_cost {
                    div { class: "card-row", span { "Cost at API prices" } span { "{cost}" } }
                    span { class: "muted small", "{cost_note(billing)}" }
                }
            }
        }
    }
}

/// What the agent's cost at API prices means for its profile.
fn cost_note(billing: Billing) -> &'static str {
    match billing {
        Billing::Environment => "Billed to the API key at these prices.",
        Billing::Console => "Billed per token, at these prices.",
        Billing::OwnModels => "As the program counts it.",
        Billing::ModelServer => {
            "An estimate by the program. A model you run yourself bills nothing."
        }
        Billing::Plan | Billing::NotSignedIn | Billing::Provider(_) => {
            "An estimate. The plan does not charge per token."
        }
    }
}

/// "48 min left", or "expired"; and whether under ten minutes remain.
pub fn cache_left(expires_at: Option<Timestamp>, now: SystemTime) -> (String, bool) {
    const LOW_MINUTES: u64 = 10;
    match expires_at.and_then(|moment| format::minutes_until(moment, now)) {
        Some(minutes) => (format!("{minutes} min left"), minutes < LOW_MINUTES),
        None if expires_at.is_some() => ("expired".to_owned(), false),
        None => ("not started".to_owned(), false),
    }
}

#[component]
fn WindowRow(window: UsageWindow, usage: WindowUsage, now: SystemTime) -> Element {
    let percent = profiles::current_utilization(&usage, now).map(format::percent);
    let shown = percent.map_or_else(|| "?".to_owned(), |percent| format!("{percent}%"));
    let width = percent.unwrap_or(0);
    let bar_class = WindowLevel::new(&usage, now).bar_class();
    let reset = usage
        .resets_at
        .and_then(|moment| format::reset_time(moment, now));
    let label = format::window_label(window);
    rsx! {
        div { class: "card-row", span { "{label}" } span { "{shown}" } }
        div { class: "bar", div { class: bar_class, style: "width: {width}%" } }
        if let Some(reset) = reset {
            span { class: "muted small", "{reset}" }
        }
    }
}

/// A part of the context bar and its legend.
#[derive(Debug, Clone, PartialEq)]
struct BarPart {
    class: &'static str,
    tokens: u32,
    label: String,
}

/// The parts the program names, or one part for the whole when it names none, as Codex does.
fn bar_parts(context: &ContextUsage) -> Vec<BarPart> {
    let part = |class, name: &str, tokens: u32| BarPart {
        class,
        tokens,
        label: format!("{name} {}", format::tokens(u64::from(tokens))),
    };
    if context.categories.is_empty() {
        return vec![part(ContextPart::Messages.class(), "Used", context.tokens)];
    }
    let parts = context
        .categories
        .iter()
        .map(|category| part(part_class(&category.name), &category.name, category.tokens));
    parts.collect()
}

#[component]
fn ContextBar(context: ContextUsage) -> Element {
    let parts = bar_parts(&context);
    let reported: u64 = parts.iter().map(|part| u64::from(part.tokens)).sum();
    // Room the parts leave in the window, when Claude Code does not report the free space.
    let rest = u64::from(context.max_tokens).saturating_sub(reported);
    rsx! {
        div { class: "context-bar", aria_hidden: true,
            for part in parts.clone() {
                div {
                    class: "context-part {part.class}",
                    style: "flex-grow: {part.tokens}",
                    title: "{part.label}",
                }
            }
            if rest > 0 {
                div { class: "context-rest", style: "flex-grow: {rest}" }
            }
        }
        div { class: "context-legend",
            for part in parts {
                span { title: "{part.label}",
                    span { class: "legend-swatch {part.class}" }
                    span { class: "legend-label", "{part.label}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_context_without_parts_shows_what_it_uses() {
        let context = ContextUsage {
            tokens: 88_000,
            max_tokens: 400_000,
            percent: 22,
            categories: Vec::new(),
        };

        let labels: Vec<(u32, String)> = bar_parts(&context)
            .into_iter()
            .map(|part| (part.tokens, part.label))
            .collect();

        assert_eq!(labels, [(88_000, "Used 88k".to_owned())]);
    }

    /// Claude Code writes these names: a rename here would leave a part grey.
    #[test]
    fn the_context_part_names_are_pinned() {
        let names: Vec<&str> = ContextPart::VARIANTS
            .iter()
            .map(|&part| part.into())
            .collect();

        assert_eq!(
            names,
            [
                "System prompt",
                "System tools",
                "MCP tools",
                "MCP server instructions",
                "Custom agents",
                "Memory files",
                "Skills",
                "Messages",
                "Autocompact buffer",
                "Free space",
            ]
        );
        assert_eq!(part_class("memory files"), "context-memory-files");
        assert_eq!(part_class("Deferred tools"), OTHER_PART_CLASS);
    }

    #[test]
    fn a_plan_window_turns_amber_near_its_limit_and_red_at_it() {
        let level = |utilization: f64, status: RateLimitStatus| {
            let usage = WindowUsage {
                utilization: Some(utilization),
                resets_at: None,
                status,
                updated_at: None,
            };
            WindowLevel::new(&usage, SystemTime::UNIX_EPOCH)
        };

        assert_eq!(level(0.42, RateLimitStatus::Allowed), WindowLevel::Normal);
        assert_eq!(level(0.79, RateLimitStatus::Allowed), WindowLevel::Normal);
        assert_eq!(
            level(0.8, RateLimitStatus::Allowed),
            WindowLevel::CloseToLimit
        );
        assert_eq!(
            level(0.3, RateLimitStatus::AllowedWarning),
            WindowLevel::CloseToLimit
        );
        assert_eq!(
            level(1.0, RateLimitStatus::AllowedWarning),
            WindowLevel::AtLimit
        );
        assert_eq!(level(0.5, RateLimitStatus::Rejected), WindowLevel::AtLimit);
    }

    #[test]
    fn the_cost_note_says_who_bills_per_token() {
        assert_eq!(
            cost_note(Billing::Console),
            "Billed per token, at these prices."
        );
        assert_eq!(
            cost_note(Billing::Environment),
            "Billed to the API key at these prices."
        );
        assert_eq!(
            cost_note(Billing::Plan),
            "An estimate. The plan does not charge per token."
        );
    }

    #[test]
    fn a_plan_window_that_reset_is_neither_amber_nor_red() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let hour = Duration::from_secs(3600);
        let level = |resets_at: SystemTime, status: RateLimitStatus| {
            let usage = WindowUsage {
                utilization: Some(0.95),
                resets_at: Timestamp::from_system_time(resets_at),
                status,
                updated_at: None,
            };
            WindowLevel::new(&usage, now)
        };

        assert_eq!(
            level(now - hour, RateLimitStatus::AllowedWarning),
            WindowLevel::Normal
        );
        assert_eq!(
            level(now - hour, RateLimitStatus::Rejected),
            WindowLevel::Normal
        );
        assert_eq!(
            level(now + hour, RateLimitStatus::AllowedWarning),
            WindowLevel::CloseToLimit
        );
        assert_eq!(
            level(now + hour, RateLimitStatus::Rejected),
            WindowLevel::AtLimit
        );
    }
}
