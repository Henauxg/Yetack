//! A scheduled task's page: its prompt, where its runs go, when it runs, and its rules. The
//! prompt box and the pickers are the new agent page's.

use std::sync::Arc;

use cockpit_app::format::{self, MODEL_CHOICES};
use cockpit_app::state::claude_defaults::{Lookup, PageDefaults};
use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::tasks::{
    self, AfterSave, AgentChoice, FormImages, Place, TaskForm, TaskMenu, TaskTab, WhenKind,
};
use cockpit_app::state::{accounts, chat_images};
use cockpit_protocol::{
    AgentWorks, KeepRuns, LastRunWorks, MAX_EVERY_HOURS, MAX_TASK_NAME_CHARS, MissedRun, Weekday,
};
use dioxus::prelude::*;
use strum::VariantArray;

use crate::bridge;
use crate::connection::{Clock, Cockpit};
use crate::ui::accounts::AccountPicker;
use crate::ui::attachments::{AttachButton, Attachments, ImageTarget};
use crate::ui::composer::mode_icon;
use crate::ui::folder_field::{FolderRows, folder_key, type_folder};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_picker::MachinePicker;
use crate::ui::new_agent_page::{DEFAULT_MODE, DEFAULT_MODEL, FormModeMenu, FormModelMenu};
use crate::ui::presence::Presence;
use crate::ui::send_later::ClockField;

/// The ids of a task page's elements, before its page's key (`bridge::page_element_id`): two task
/// pages may show at once.
const NAME_ID: &str = "task-name";
const PROMPT_ID: &str = "task-prompt";
const MACHINE_ID: &str = "task-machine";
const ATTACH_ID: &str = "task-attach-input";
/// What "An existing agent" says of its runs.
const EXISTING_AGENT_HELP: &str = "Each run sends the prompt to this agent as a message. It keeps what it learned, but its context grows, and a run waits while you talk to it.";
/// The When line under the schedule: the next runs, or why the schedule cannot run.
const WHEN_HELP_CLASS: &str = "task-help task-when-help";

#[component]
pub fn TaskPage(form: TaskForm) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let tab = form.tab();
    let id = |base: &str| bridge::page_element_id(base, PageKey::Task(tab));
    let (name_id, prompt_id, machine_id, attach_id) =
        (id(NAME_ID), id(PROMPT_ID), id(MACHINE_ID), id(ATTACH_ID));
    let focus_name = name_id.clone();
    // The fields start from the drafts, then follow the keyboard alone.
    let name_seed = use_hook(|| cockpit.drafts.peek().task(tab).name.clone());
    let prompt_seed = use_hook(|| cockpit.drafts.peek().task(tab).prompt.clone());
    let editing = form.task.is_some();
    let menu_open = form.menu.is_some();
    let heading = if editing {
        "Scheduled task"
    } else {
        "New scheduled task"
    };
    let (machines, account, machine_name, preview, choices) = {
        let state = cockpit.state.read();
        let account = accounts::shows_labels(&state, form.machine)
            .then(|| tasks::form_account(&state, &form));
        (
            tasks::machine_options(&state, &form),
            account,
            MachineName::of(&state, form.machine),
            tasks::preview(&state, &form, now()),
            tasks::agent_choices(&state, form.machine),
        )
    };
    let picked = form
        .agent
        .and_then(|agent| choices.iter().find(|choice| choice.agent == agent).cloned());
    let off_label = if machine_name.local {
        "When this computer was off at that time".to_owned()
    } else {
        format!("When {} was off at that time", machine_name.name)
    };
    let save = move |then: AfterSave| {
        cockpit.change_with_drafts(|state, drafts| {
            tasks::save(state, drafts, tab, then, now())
                .into_iter()
                .collect()
        });
    };
    let model_label = form
        .model
        .as_deref()
        .and_then(|alias| MODEL_CHOICES.iter().find(|choice| choice.alias == alias))
        .map_or(DEFAULT_MODEL, |choice| choice.label);
    let effort_label = form.effort.map(format::effort_label);
    let mode_label = form.mode.map_or(DEFAULT_MODE, format::mode_label);
    let model_open = form.menu == Some(TaskMenu::Model);
    let mode_open = form.menu == Some(TaskMenu::Mode);
    let toggle = move |menu: TaskMenu| {
        move |event: MouseEvent| {
            event.stop_propagation();
            cockpit.update(|state| tasks::toggle_menu(state, tab, menu));
        }
    };
    let saving = form.saving;
    rsx! {
        div {
            class: "page-form task-form",
            aria_label: heading,
            onclick: move |event| {
                event.stop_propagation();
                if menu_open {
                    cockpit.update(|state| tasks::with_form(state, tab, |form| form.menu = None));
                }
            },
            div { class: "page-body task-body",
                div { class: "field-group",
                    label { class: "field-label", r#for: "{name_id}", "Name" }
                    input {
                        id: "{name_id}",
                        class: "text-field",
                        r#type: "text",
                        maxlength: "{MAX_TASK_NAME_CHARS}",
                        placeholder: "What the task does, such as Deps update",
                        initial_value: "{name_seed}",
                        onmounted: move |_| {
                            if !editing {
                                bridge::focus_field_at_end(&focus_name);
                            }
                        },
                        oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.task_mut(tab).name = event.value()),
                    }
                }
                div { class: "field-group",
                    label { class: "field-label", r#for: "{prompt_id}", "Prompt" }
                    div { class: "prompt-box",
                        TaskImages { images: form.images.clone(), tab }
                        textarea {
                            id: "{prompt_id}",
                            class: "prompt-input",
                            rows: "3",
                            placeholder: "What should each run do?",
                            initial_value: "{prompt_seed}",
                            oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.task_mut(tab).prompt = event.value()),
                            onkeydown: move |event: KeyboardEvent| {
                                let command = event.modifiers().ctrl() || event.modifiers().meta();
                                if command && event.key() == Key::Enter && !event.is_auto_repeating() {
                                    event.prevent_default();
                                    save(AfterSave::Close);
                                }
                            },
                        }
                        div { class: "prompt-tools",
                            AttachButton { input_id: attach_id, target: ImageTarget::Task(tab), busy: saving.is_some() }
                            div { class: "menu-anchor",
                                button {
                                    class: if model_open { "menu-button raised open" } else { "menu-button raised" },
                                    aria_haspopup: "menu",
                                    aria_expanded: model_open,
                                    title: "Model and effort",
                                    onclick: toggle(TaskMenu::Model),
                                    "{model_label}"
                                    if let Some(effort) = effort_label {
                                        span { class: "muted button-level", "{effort}" }
                                    }
                                    Icon { kind: IconKind::ChevronDown, size: 12 }
                                }
                                Presence { open: model_open,
                                    FormModelMenu {
                                        model: form.model.clone(),
                                        effort: form.effort,
                                        defaults: PageDefaults { effort: Lookup::Nothing, model: None },
                                        on_model: move |model| cockpit.update(|state| tasks::with_form(state, tab, |form| form.model = model)),
                                        on_effort: move |effort| cockpit.update(|state| tasks::with_form(state, tab, |form| form.effort = effort)),
                                    }
                                }
                            }
                            span { class: "spacer" }
                            div { class: "menu-anchor",
                                button {
                                    class: if mode_open { "menu-button open" } else { "menu-button" },
                                    aria_haspopup: "menu",
                                    aria_expanded: mode_open,
                                    title: "Permission mode",
                                    onclick: toggle(TaskMenu::Mode),
                                    Icon { kind: mode_icon(form.mode.unwrap_or_default()), size: 14 }
                                    "{mode_label}"
                                    Icon { kind: IconKind::ChevronDown, size: 12 }
                                }
                                Presence { open: mode_open,
                                    FormModeMenu {
                                        mode: form.mode,
                                        on_mode: move |mode| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                                            form.mode = mode;
                                            form.menu = None;
                                        })),
                                    }
                                }
                            }
                        }
                    }
                    span { class: "task-help", "{tasks::PROMPT_HELP}" }
                }
                div { class: "field-group",
                    span { class: "field-label", "Runs in" }
                    Segmented {
                        label: "Runs in",
                        options: vec!["A new agent each run", "An existing agent"],
                        chosen: usize::from(form.place == Place::Agent),
                        on_pick: move |index: usize| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                            form.place = if index == 0 { Place::NewAgent } else { Place::Agent };
                            form.menu = None;
                        })),
                    }
                    if form.place == Place::NewAgent {
                        div { class: "task-line",
                            if !machines.is_empty() {
                                MachinePicker {
                                    id: machine_id.clone(),
                                    options: machines.clone(),
                                    picked: Some(form.machine),
                                    open: form.menu == Some(TaskMenu::Machine),
                                    on_toggle: move |()| cockpit.update(|state| tasks::toggle_menu(state, tab, TaskMenu::Machine)),
                                    on_pick: move |machine| cockpit.update(|state| tasks::pick_machine(state, tab, machine)),
                                }
                            }
                            if let Some(account) = account {
                                AccountPicker {
                                    machine: form.machine,
                                    account,
                                    open: form.menu == Some(TaskMenu::Account),
                                    title: "Account each run's agent runs with".to_owned(),
                                    manage: false,
                                    on_toggle: move |()| cockpit.update(|state| tasks::toggle_menu(state, tab, TaskMenu::Account)),
                                    on_pick: move |id| cockpit.update(|state| tasks::pick_account(state, tab, id)),
                                }
                            }
                            TaskFolder { machine: machine_name.name.clone(), tab }
                        }
                        if let Some(list) = form.folders.clone() {
                            FolderRows { list, owner: FieldOwner::Task(tab), escape: "Esc to close the list" }
                        }
                    } else {
                        div { class: "task-line",
                            AgentPicker {
                                tab,
                                machine: machine_name.name.clone(),
                                picked: picked.clone(),
                                choices: choices.clone(),
                                open: form.menu == Some(TaskMenu::Agent),
                            }
                        }
                        span { class: "task-help", "{EXISTING_AGENT_HELP}" }
                        SettingRow {
                            label: "When the agent works at that time".to_owned(),
                            help: None,
                            options: vec!["Send after its turn", "Skip this run"],
                            chosen: usize::from(form.if_agent_works == AgentWorks::Skip),
                            on_pick: move |index: usize| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                                form.if_agent_works = if index == 0 { AgentWorks::SendAfterTurn } else { AgentWorks::Skip };
                            })),
                        }
                    }
                }
                div { class: "field-group",
                    span { class: "field-label", "When" }
                    Segmented {
                        label: "When",
                        options: WhenKind::VARIANTS.iter().map(|kind| kind.label()).collect::<Vec<_>>(),
                        chosen: WhenKind::VARIANTS.iter().position(|kind| *kind == form.when).unwrap_or(0),
                        on_pick: move |index: usize| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                            form.when = WhenKind::VARIANTS.get(index).copied().unwrap_or_default();
                        })),
                    }
                    WhenFields { form: form.clone() }
                    span { class: WHEN_HELP_CLASS, "{preview}" }
                }
                div { class: "task-divider" }
                if form.place == Place::NewAgent {
                    SettingRow {
                        label: "When the last run still works".to_owned(),
                        help: Some("Its agent may still be busy, or wait for you.".to_owned()),
                        options: vec!["Skip this run", "Run anyway"],
                        chosen: usize::from(form.if_last_run_works == LastRunWorks::RunAnyway),
                        on_pick: move |index: usize| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                            form.if_last_run_works = if index == 0 { LastRunWorks::Skip } else { LastRunWorks::RunAnyway };
                        })),
                    }
                }
                SettingRow {
                    label: off_label,
                    help: None,
                    options: vec!["Run once when it is back", "Skip"],
                    chosen: usize::from(form.if_missed == MissedRun::Skip),
                    on_pick: move |index: usize| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                        form.if_missed = if index == 0 { MissedRun::RunOnce } else { MissedRun::Skip };
                    })),
                }
                if form.place == Place::NewAgent {
                    SettingRow {
                        label: "Agents of past runs".to_owned(),
                        help: Some("A run that needs you, works, or that you marked stays.".to_owned()),
                        options: vec!["Keep all", "Keep the last 5"],
                        chosen: usize::from(form.keep == KeepRuns::LastFive),
                        on_pick: move |index: usize| cockpit.update(|state| tasks::with_form(state, tab, |form| {
                            form.keep = if index == 0 { KeepRuns::All } else { KeepRuns::LastFive };
                        })),
                    }
                }
            }
            div { class: "task-foot",
                if let Some(error) = &form.error {
                    span { class: "form-error", role: "alert", "{error}" }
                }
                div { class: "page-actions",
                    button {
                        class: if saving.is_some() { "button disabled" } else { "button" },
                        disabled: saving.is_some(),
                        aria_busy: saving == Some(AfterSave::RunNow),
                        title: if editing { "Save the task, then run it now" } else { "Save the task, then run it now, whatever its time" },
                        onclick: move |_| save(AfterSave::RunNow),
                        if saving == Some(AfterSave::RunNow) {
                            span { class: "spinner", aria_hidden: true }
                        } else {
                            Icon { kind: IconKind::RunNow, size: 12 }
                        }
                        "Run now"
                    }
                    span { class: "spacer" }
                    button {
                        class: "button",
                        onclick: move |_| cockpit.update(|state| pages::close(state, PageKey::Task(tab))),
                        "Cancel"
                    }
                    button {
                        class: if saving.is_some() { "button primary disabled" } else { "button primary" },
                        disabled: saving.is_some(),
                        aria_busy: saving == Some(AfterSave::Close),
                        onclick: move |_| save(AfterSave::Close),
                        if saving == Some(AfterSave::Close) {
                            span { class: "spinner", aria_hidden: true }
                            "Saving"
                        } else {
                            "Save the task"
                        }
                    }
                }
            }
        }
    }
}

/// The fields of the chosen "When": a date, days, a step of hours, and a time.
#[component]
fn WhenFields(form: TaskForm) -> Element {
    let cockpit: Cockpit = use_context();
    let tab = form.tab();
    let time_field = rsx! {
        ClockField {
            class: "task-time",
            title: "The time it runs, as HH:MM, on this computer's clock",
            value: form.time.clone(),
            on_input: move |time| cockpit.update(|state| tasks::type_time(state, tab, time)),
        }
    };
    rsx! {
        div { class: "task-line",
            match form.when {
                WhenKind::Once => rsx! {
                    input {
                        class: "text-field task-date",
                        r#type: "date",
                        aria_label: "Date",
                        initial_value: "{tasks::date_text(form.date)}",
                        oninput: move |event: FormEvent| {
                            if let Some(date) = tasks::parse_date(&event.value()) {
                                cockpit.update(|state| tasks::with_form(state, tab, |form| form.date = date));
                            }
                        },
                    }
                    span { class: "task-word", "at" }
                    {time_field}
                },
                WhenKind::EveryDay => rsx! {
                    span { class: "task-word", "At" }
                    {time_field}
                },
                WhenKind::SomeDays => rsx! {
                    div { class: "day-chips", role: "group", aria_label: "Days",
                        for day in Weekday::VARIANTS.iter().copied() {
                            {
                                let on = form.days.contains(&day);
                                rsx! {
                                    button {
                                        key: "{tasks::weekday_label(day)}",
                                        class: if on { "day-chip on" } else { "day-chip" },
                                        aria_pressed: on,
                                        onclick: move |_| cockpit.update(|state| tasks::toggle_day(state, tab, day)),
                                        "{tasks::weekday_label(day)}"
                                    }
                                }
                            }
                        }
                    }
                    span { class: "task-word", "at" }
                    {time_field}
                },
                WhenKind::EveryFewHours => rsx! {
                    span { class: "task-word", "Every" }
                    input {
                        class: "text-field task-every",
                        r#type: "number",
                        min: "1",
                        max: "{MAX_EVERY_HOURS}",
                        aria_label: "Hours between two runs",
                        initial_value: "{form.every}",
                        oninput: move |event: FormEvent| cockpit.update(|state| tasks::type_every(state, tab, &event.value())),
                    }
                    span { class: "task-word", "hours, from" }
                    {time_field}
                },
            }
        }
    }
}

/// The agent each run sends its prompt to, and the menu of the machine's agents.
#[component]
fn AgentPicker(
    tab: TaskTab,
    machine: String,
    picked: Option<AgentChoice>,
    choices: Vec<AgentChoice>,
    open: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let chosen = picked.as_ref().map(|choice| choice.agent);
    rsx! {
        div { class: "menu-anchor task-agent",
            button {
                class: if open { "menu-button open" } else { "menu-button" },
                aria_haspopup: "menu",
                aria_expanded: open,
                title: picked.as_ref().map_or_else(|| "Pick the agent".to_owned(), |choice| format!("{machine} · {}", choice.title)),
                onclick: move |event| {
                    event.stop_propagation();
                    cockpit.update(|state| tasks::toggle_menu(state, tab, TaskMenu::Agent));
                },
                Icon { kind: IconKind::Server, size: 13 }
                span { class: "task-agent-machine", "{machine} ·" }
                match &picked {
                    Some(choice) => rsx! {
                        span { class: "status-dot {format::status_class(choice.status)}", aria_hidden: true }
                        span { class: "menu-button-label", "{choice.title}" }
                    },
                    None => rsx! {
                        span { class: "menu-button-label muted", "Pick an agent" }
                    },
                }
                Icon { kind: IconKind::ChevronDown, size: 12 }
            }
            Presence { open,
                div {
                    class: "popover menu form-menu agent-pick-menu scroll",
                    onclick: move |event| event.stop_propagation(),
                    span { class: "menu-title", "Agents on {machine}" }
                    if choices.is_empty() {
                        span { class: "menu-note", "No agent runs on {machine}." }
                    }
                    for choice in choices {
                        {
                            let agent = choice.agent;
                            let on = chosen == Some(agent);
                            rsx! {
                                button {
                                    key: "{agent.get()}",
                                    class: if on { "menu-item chosen" } else { "menu-item" },
                                    aria_pressed: on,
                                    title: "{choice.title}",
                                    onclick: move |_| cockpit.update(|state| tasks::pick_agent(state, tab, agent)),
                                    span { class: "status-dot {format::status_class(choice.status)}", aria_hidden: true }
                                    span { class: "menu-label", "{choice.title}" }
                                    if on {
                                        Icon { kind: IconKind::Check, size: 14 }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A row of choices, one pressed.
#[component]
fn Segmented(
    label: &'static str,
    options: Vec<&'static str>,
    chosen: usize,
    on_pick: EventHandler<usize>,
) -> Element {
    rsx! {
        div { class: "segmented", role: "group", aria_label: label,
            for (index, option) in options.into_iter().enumerate() {
                button {
                    key: "{option}",
                    class: if index == chosen { "segment chosen" } else { "segment" },
                    aria_pressed: index == chosen,
                    onclick: move |event: MouseEvent| {
                        event.stop_propagation();
                        on_pick.call(index);
                    },
                    "{option}"
                }
            }
        }
    }
}

/// A rule of the task: its question, a help line that stays visible, and its choices.
#[component]
fn SettingRow(
    label: String,
    help: Option<String>,
    options: Vec<&'static str>,
    chosen: usize,
    on_pick: EventHandler<usize>,
) -> Element {
    rsx! {
        div { class: "setting-row",
            div { class: "setting-text",
                span { class: "setting-label", "{label}" }
                if let Some(help) = &help {
                    span { class: "setting-help", "{help}" }
                }
            }
            Segmented { label: "Choices", options, chosen, on_pick }
        }
    }
}

/// The folder each run's agent starts in, with the folder completion of the other pages. Its
/// text starts from the draft each time it shows, then follows the keyboard alone.
#[component]
fn TaskFolder(machine: String, tab: TaskTab) -> Element {
    let cockpit: Cockpit = use_context();
    let owner = FieldOwner::Task(tab);
    let seed = use_hook(|| cockpit.drafts.peek().folder(owner).to_owned());
    rsx! {
        div { class: "folder-field task-folder",
            Icon { kind: IconKind::Folder, size: 14 }
            input {
                id: bridge::folder_field_id(owner),
                "data-path-field": "",
                class: "folder-input mono",
                r#type: "text",
                spellcheck: false,
                aria_label: "Folder on {machine}",
                placeholder: "The folder's full path on {machine}",
                initial_value: "{seed}",
                oninput: move |event: FormEvent| type_folder(cockpit, owner, event.value()),
                onkeydown: move |event: KeyboardEvent| folder_key(cockpit, owner, &event, || {}),
            }
        }
    }
}

/// The prompt's images. The task's own show as placeholders until `tasks.images` answers, and stay
/// still with a Retry when it failed.
#[component]
fn TaskImages(images: FormImages, tab: TaskTab) -> Element {
    let cockpit: Cockpit = use_context();
    let drafted = cockpit.drafts.read().task(tab).images.clone();
    let (unloaded, failure) = match images {
        FormImages::Fetching { count, .. } => (count, None),
        FormImages::NotLoaded { count, why } => (count, Some(why)),
        FormImages::InDraft { .. } => (0, None),
    };
    let thumb = if failure.is_some() {
        "attachment-thumb unloaded"
    } else {
        "skeleton attachment-thumb"
    };
    rsx! {
        if unloaded > 0 {
            div {
                class: "attachments",
                role: "status",
                aria_label: if failure.is_some() { "The task's images did not load" } else { "Loading the task's images" },
                for index in 0..unloaded {
                    span { key: "{index}", class: "attachment placeholder",
                        span { class: thumb }
                        span { class: "mono", "Image {index + 1}" }
                    }
                }
            }
        }
        if let Some(why) = failure {
            div { class: "task-images-failed",
                span { class: "form-error", role: "alert", "The task's images did not load: {why}" }
                button {
                    class: "button small",
                    onclick: move |_| cockpit.update(move |state| tasks::retry_images(state, tab)),
                    "Retry"
                }
            }
        }
        Attachments {
            images: drafted,
            target: ImageTarget::Task(tab),
            on_open: move |index: usize| {
                let image = cockpit.drafts.peek().task(tab).images.get(index).cloned();
                if let Some(image) = image {
                    cockpit.update(|state| chat_images::open_app_image(state, Arc::new(image)));
                }
            },
            numbered_after: usize::try_from(unloaded).unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The When line is one line for a refusal and two for the next runs: the page below it
    /// must not move as the user types a time.
    #[test]
    fn the_when_line_keeps_the_height_of_two_lines() {
        const STYLESHEET: &str = include_str!("../style.css");
        let px = |selector: &str, property: &str| -> Option<f64> {
            let (_, rest) = STYLESHEET.split_once(&format!("\n{selector} {{"))?;
            let (body, _) = rest.split_once('}')?;
            body.lines().find_map(|line| {
                line.trim()
                    .strip_prefix(&format!("{property}: "))
                    .and_then(|value| value.strip_suffix("px;"))
                    .and_then(|value| value.parse().ok())
            })
        };
        let class = WHEN_HELP_CLASS.rsplit(' ').next().unwrap_or_default();

        let line = px(".task-help", "line-height");
        let reserved = px(&format!(".{class}"), "min-height");

        assert!(WHEN_HELP_CLASS.starts_with("task-help "));
        assert_eq!(reserved, line.map(|line| 2.0 * line));
    }
}
