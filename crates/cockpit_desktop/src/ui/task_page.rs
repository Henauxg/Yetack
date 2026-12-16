//! A scheduled task's page: its prompt, where its runs go, when it runs, and its rules. The
//! prompt is the shared prompt box, and the pickers are the new agent page's.

use cockpit_app::format;
use cockpit_app::state::accounts;
use cockpit_app::state::claude_defaults::{Lookup, PageDefaults};
use cockpit_app::state::folder_field::FieldOwner;
use cockpit_app::state::machines::MachineName;
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::prompt_box::PromptField;
use cockpit_app::state::tasks::{
    self, AfterSave, AgentChoice, FormImages, Place, TaskForm, TaskMenu, TaskTab, WhenKind,
};
use cockpit_protocol::{
    AgentId, AgentWorks, KeepRuns, LastRunWorks, MAX_EVERY_HOURS, MAX_TASK_NAME_CHARS, MissedRun,
    Weekday,
};
use dioxus::prelude::*;
use strum::VariantArray;

use crate::bridge::{self, HIGHLIGHTED_CLASS};
use crate::connection::{Clock, Cockpit};
use crate::ui::accounts::AccountPicker;
use crate::ui::dialogs::use_pointer_moves;
use crate::ui::folder_field::{FolderRows, folder_key, type_folder};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::machine_picker::MachinePicker;
use crate::ui::presence::Presence;
use crate::ui::prompt_box::{PromptBox, PromptTarget, SubmitKey, prompt_field_id};
use crate::ui::prompt_menus::{ModePick, ModelPick};
use crate::ui::search_field::{KeptRows, Marked, SearchField};
use crate::ui::send_later::ClockField;
use crate::ui::voice::stop_dictation_first;
use crate::voice_desk::VoiceDesk;
use crate::voice_state::Destination;

/// The ids of a task page's elements, before its page's key (`bridge::page_element_id`): two task
/// pages may show at once.
const NAME_ID: &str = "task-name";
const MACHINE_ID: &str = "task-machine";
const AGENT_BUTTON_ID: &str = "task-agent";
const AGENT_SEARCH_ID: &str = "task-agent-search";
const AGENT_ROWS_ID: &str = "task-agent-rows";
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
    let (name_id, machine_id) = (id(NAME_ID), id(MACHINE_ID));
    let prompt_id = prompt_field_id(PromptField::Task(tab));
    let focus_name = name_id.clone();
    // The fields start from the drafts, then follow the keyboard alone.
    let name_seed = use_hook(|| cockpit.drafts.peek().task(tab).name.clone());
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
    // Hooks keep the menus' handlers: a callback made in each render, as the clock ticks, stays
    // allocated until the page closes.
    let toggle_model = use_callback(move |()| {
        cockpit.update(|state| tasks::toggle_menu(state, tab, TaskMenu::Model));
    });
    let pick_model = use_callback(move |model| {
        cockpit.update(|state| tasks::with_form(state, tab, |form| form.model = model));
    });
    let pick_effort = use_callback(move |effort| {
        cockpit.update(|state| tasks::with_form(state, tab, |form| form.effort = effort));
    });
    let toggle_mode = use_callback(move |()| {
        cockpit.update(|state| tasks::toggle_menu(state, tab, TaskMenu::Mode));
    });
    let pick_mode = use_callback(move |mode| {
        cockpit.update(|state| {
            tasks::with_form(state, tab, |form| {
                form.mode = mode;
                form.menu = None;
            });
        });
    });
    let voice: VoiceDesk = use_context();
    let dictated = Destination::Prompt(PromptField::Task(tab));
    // A click stops a dictation into the prompt, and the next one saves the prompt with its words.
    let save = move |then: AfterSave| {
        if stop_dictation_first(voice, |to| to == dictated) {
            return;
        }
        cockpit.change_with_drafts(|state, drafts| {
            tasks::save(state, drafts, tab, then, now())
                .into_iter()
                .collect()
        });
    };
    let submit = use_callback(move |()| save(AfterSave::Close));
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
                    PromptBox {
                        target: PromptTarget::Field(PromptField::Task(tab)),
                        placeholder: "What should each run do?",
                        rows: 3,
                        submit: SubmitKey::CommandEnter,
                        on_submit: submit,
                        attach_busy: saving.is_some(),
                        numbered_after: usize::try_from(unloaded_images(&form.images)).unwrap_or_default(),
                        head: rsx! { TaskImages { images: form.images.clone(), tab } },
                        model: ModelPick::Form {
                            model: form.model.clone(),
                            effort: form.effort,
                            defaults: PageDefaults { effort: Lookup::Nothing, model: None },
                            open: form.menu == Some(TaskMenu::Model),
                            on_toggle: toggle_model,
                            on_model: pick_model,
                            on_effort: pick_effort,
                        },
                        mode: ModePick::Form {
                            mode: form.mode,
                            open: form.menu == Some(TaskMenu::Mode),
                            on_toggle: toggle_mode,
                            on_mode: pick_mode,
                        },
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
                                total: choices.len(),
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

/// The agent each run sends its prompt to, and the menu of the machine's agents with its search.
#[component]
fn AgentPicker(
    tab: TaskTab,
    machine: String,
    picked: Option<AgentChoice>,
    /// How many agents the machine has, before the search.
    total: usize,
    open: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let button_id = bridge::page_element_id(AGENT_BUTTON_ID, PageKey::Task(tab));
    let back = button_id.clone();
    // The picked agent's last activity renders the picker again: a hook keeps one handler, as the
    // page's menus do.
    let focus_back = use_callback(move |()| bridge::focus_field(&back));
    rsx! {
        div { class: "menu-anchor task-agent",
            button {
                id: "{button_id}",
                class: if open { "menu-button open" } else { "menu-button" },
                aria_haspopup: "listbox",
                aria_expanded: open,
                title: picked.as_ref().map_or_else(|| "Pick the agent".to_owned(), |choice| format!("{machine} · {}", choice.title)),
                onclick: move |event| {
                    event.stop_propagation();
                    cockpit.update_with_drafts(|state, drafts| tasks::toggle_agent_menu(state, drafts, tab));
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
                AgentMenu {
                    tab,
                    machine: machine.clone(),
                    picked: picked.as_ref().map(|choice| choice.agent),
                    total,
                    on_close: focus_back,
                }
            }
        }
    }
}

/// The existing agent menu: its search field, the agents it leaves, and the keys.
#[component]
fn AgentMenu(
    tab: TaskTab,
    machine: String,
    picked: Option<AgentId>,
    total: usize,
    /// A pick or Esc closed the menu: the focus goes back to its button.
    on_close: EventHandler<()>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let Clock(now) = use_context::<Clock>();
    let pointer = use_pointer_moves();
    let (rows, search) = {
        let state = cockpit.state.read();
        let drafts = cockpit.drafts.read();
        (
            tasks::agent_rows(&state, &drafts, tab),
            drafts.task(tab).agents.clone(),
        )
    };
    let searching = search.is_searching();
    let title = if searching {
        format!("Agents on {machine} · {} of {total}", rows.len())
    } else {
        format!("Agents on {machine}")
    };
    let empty = if total == 0 {
        format!("No agent runs on {machine}.")
    } else {
        "No agent matches.".to_owned()
    };
    let page = PageKey::Task(tab);
    let now = now();
    // The clock renders the menu each second: hooks keep the search field's handlers.
    let on_input = use_callback(move |query| {
        cockpit.with_drafts(|_, drafts| tasks::type_agent_query(drafts, tab, query));
    });
    let on_step = use_callback(move |direction| {
        cockpit.with_drafts(|state, drafts| tasks::agent_step(state, drafts, tab, direction));
    });
    let on_enter = use_callback(move |()| {
        cockpit.update_with_drafts(|state, drafts| tasks::agent_pick(state, drafts, tab, None));
        if tasks::form(&cockpit.state.peek(), tab).is_some_and(|form| form.menu.is_none()) {
            on_close.call(());
        }
    });
    let on_escape = use_callback(move |()| on_close.call(()));
    rsx! {
        div {
            class: "popover menu form-menu agent-pick-menu",
            onclick: move |event| event.stop_propagation(),
            SearchField {
                id: bridge::page_element_id(AGENT_SEARCH_ID, page),
                class: "picker-search",
                field_class: "picker-search-input",
                placeholder: "Find an agent by its title, folder or machine",
                aria_label: "Find an agent",
                seed: String::new(),
                on_input,
                on_step,
                on_enter,
                on_escape,
            }
            span { class: "menu-title", "{title}" }
            KeptRows {
                id: bridge::page_element_id(AGENT_ROWS_ID, page),
                class: "agent-pick-rows scroll",
                aria_label: "Agents on {machine}",
                if rows.is_empty() {
                    span { class: "list-empty", "{empty}" }
                }
                for (index, choice) in rows.into_iter().enumerate() {
                    {
                        let agent = choice.agent;
                        let lit = index == search.highlighted;
                        let on = picked == Some(agent);
                        let state_text = choice.state_text(now);
                        let mut class = vec!["agent-pick-row"];
                        if lit {
                            class.push(HIGHLIGHTED_CLASS);
                        }
                        rsx! {
                            button {
                                key: "{agent.get()}",
                                class: class.join(" "),
                                role: "option",
                                tabindex: -1,
                                aria_selected: on,
                                title: "{choice.title}",
                                // Writing the drafts renders their readers: only a new row does.
                                onmousemove: move |event: MouseEvent| {
                                    if pointer.moved(&event) && cockpit.drafts.peek().task(tab).agents.highlighted != index {
                                        cockpit.with_drafts(|state, drafts| tasks::agent_point(state, drafts, tab, index));
                                    }
                                },
                                onclick: move |_| {
                                    cockpit.update_with_drafts(|state, drafts| tasks::agent_pick(state, drafts, tab, Some(index)));
                                    on_close.call(());
                                },
                                span { class: "status-dot {format::status_class(choice.status)}", aria_hidden: true }
                                span { class: "agent-pick-text",
                                    span { class: "agent-pick-title",
                                        if let Some(run_of) = &choice.run_of {
                                            span { class: "row-run", title: "{run_of}",
                                                Icon { kind: IconKind::CalendarClock, size: 12 }
                                            }
                                        }
                                        span { class: "agent-pick-name",
                                            Marked { text: choice.title.clone(), query: search.query.clone() }
                                        }
                                    }
                                    span { class: "agent-pick-folder mono", title: "{choice.folder}",
                                        span { dir: "ltr",
                                            Marked { text: choice.folder.clone(), query: search.query.clone() }
                                        }
                                    }
                                }
                                span { class: "agent-pick-meta",
                                    "{state_text}"
                                    if on {
                                        Icon { kind: IconKind::Check, size: 13 }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            span { class: "picker-foot", "Up and Down to move, Enter to pick, Esc to close" }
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

/// How many of the task's own images show as placeholders.
fn unloaded_images(images: &FormImages) -> u32 {
    match images {
        FormImages::Fetching { count, .. } | FormImages::NotLoaded { count, .. } => *count,
        FormImages::InDraft { .. } => 0,
    }
}

/// The task's own images, as placeholders until `tasks.images` answers, and still with a Retry
/// when it failed. The prompt box shows the images of the draft after them.
#[component]
fn TaskImages(images: FormImages, tab: TaskTab) -> Element {
    let cockpit: Cockpit = use_context();
    let unloaded = unloaded_images(&images);
    let failure = match images {
        FormImages::NotLoaded { why, .. } => Some(why),
        FormImages::Fetching { .. } | FormImages::InDraft { .. } => None,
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
