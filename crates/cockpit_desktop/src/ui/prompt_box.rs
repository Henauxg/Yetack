//! The prompt box that the composer, the new agent page and a scheduled task's page share: the
//! text field, its images, its "/" palette, dictation, and the model and mode menus. A feature
//! written here reaches every prompt. Each place turns on what it needs ([`Features`]), and adds
//! its own parts around the box and in its row of tools.
//!
//! The composer's field takes its keys through the page's script, with one undo history per
//! agent. A page's field takes them in its own key handler.

use std::sync::Arc;

use cockpit_app::state::field_palette::{self, Field, PaletteKey};
use cockpit_app::state::pages::PageKey;
use cockpit_app::state::prompt_box::{self, PromptField};
use cockpit_app::state::{AppState, actions, chat_images};
use cockpit_protocol::{AgentId, Image};
use dioxus::prelude::*;

use crate::bridge::{self, ATTACH_INPUT_ID, COMPOSER_ID};
use crate::connection::Cockpit;
use crate::ui::attachments::{AttachButton, Attachments};
use crate::ui::icons::{Icon, IconKind};
use crate::ui::palette::{FieldPalette, open_on_typed_word, palette_key_of, press_in_palette};
use crate::ui::prompt_menus::{ModeButton, ModePick, ModelButton, ModelPick};
use crate::ui::voice::{
    AwayStrip, FieldMic, FieldWordsRow, MicButton, VoiceStrip, stop_dictation_first,
};
use crate::voice_desk::VoiceDesk;
use crate::voice_state::{self, Destination};

/// The new agent page's first message.
pub const NEW_AGENT_PROMPT_ID: &str = "new-agent-prompt";
/// The ids of a task page's prompt parts, before its page's key (`bridge::page_element_id`): two
/// task pages may show at once.
const TASK_PROMPT_ID: &str = "task-prompt";
const TASK_ATTACH_ID: &str = "task-attach-input";
const TASK_VOICE_ID: &str = "task-voice";
const NEW_AGENT_ATTACH_ID: &str = "new-agent-attach-input";
/// The clip of a dictation's words under the first message.
const NEW_AGENT_VOICE_ID: &str = "new-agent-voice";

/// The prompt a box edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptTarget {
    /// The agent's draft, in the composer.
    Composer(AgentId),
    /// A page's prompt.
    Field(PromptField),
}

/// What a prompt box offers besides its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Features {
    /// The "+" button, a paste in its page, and the thumbnails.
    pub images: bool,
    /// The "/" palette of commands and skills.
    pub palette: bool,
    /// The mic and the talk key.
    pub dictation: bool,
    /// A page's "/" button, which starts a "/" word in the field. The composer draws its own,
    /// which opens the palette as a menu.
    pub slash_button: bool,
}

impl PromptTarget {
    pub fn features(self) -> Features {
        match self {
            Self::Composer(_) => Features {
                images: true,
                palette: true,
                dictation: true,
                slash_button: false,
            },
            Self::Field(PromptField::NewAgent) => Features {
                images: true,
                palette: true,
                dictation: true,
                slash_button: true,
            },
            Self::Field(PromptField::Task(_)) => Features {
                images: true,
                palette: true,
                dictation: true,
                slash_button: true,
            },
        }
    }

    /// The id of the hidden file input that the "+" opens.
    fn attach_input_id(self) -> String {
        match self {
            Self::Composer(_) => ATTACH_INPUT_ID.to_owned(),
            Self::Field(PromptField::NewAgent) => NEW_AGENT_ATTACH_ID.to_owned(),
            Self::Field(PromptField::Task(tab)) => {
                bridge::page_element_id(TASK_ATTACH_ID, PageKey::Task(tab))
            }
        }
    }
}

/// The text field of a page's prompt.
pub fn prompt_field_id(field: PromptField) -> String {
    match field {
        PromptField::NewAgent => NEW_AGENT_PROMPT_ID.to_owned(),
        PromptField::Task(tab) => bridge::page_element_id(TASK_PROMPT_ID, PageKey::Task(tab)),
    }
}

/// The clip of a dictation's words under a page's prompt.
fn words_clip_id(field: PromptField) -> String {
    match field {
        PromptField::NewAgent => NEW_AGENT_VOICE_ID.to_owned(),
        PromptField::Task(tab) => bridge::page_element_id(TASK_VOICE_ID, PageKey::Task(tab)),
    }
}

/// The prompt an image pasted in the page named `page` goes to: that page's prompt when it takes
/// images, and none in another page.
pub fn pasted_into(page: &str) -> Option<PromptTarget> {
    PageKey::from_page(page)
        .and_then(PromptField::of_page)
        .map(PromptTarget::Field)
        .filter(|target| target.features().images)
}

/// Whether a page's prompt that takes dictation shows, where the talk key then works.
pub fn dictating_prompt_shown(state: &AppState) -> bool {
    state
        .ui
        .pages
        .iter()
        .filter_map(|open| PromptField::of_page(open.key))
        .filter(|field| PromptTarget::Field(*field).features().dictation)
        .any(|field| voice_state::prompt_shown(state, field))
}

/// Adds `image` to the prompt of `target`, unless it is over a prompt's limit.
pub fn add_image(
    cockpit: Cockpit,
    target: PromptTarget,
    image: Image,
) -> Result<(), actions::ImageTooLarge> {
    match target {
        PromptTarget::Composer(agent) => {
            cockpit.with_drafts(|_, drafts| actions::add_image(drafts, agent, image))
        }
        PromptTarget::Field(field) => {
            let mut added = Ok(());
            cockpit.update_with_drafts(|state, drafts| {
                added = prompt_box::add_image(state, drafts, field, image);
            });
            added
        }
    }
}

pub fn remove_image(cockpit: Cockpit, target: PromptTarget, index: usize) {
    match target {
        PromptTarget::Composer(agent) => {
            cockpit.with_drafts(|_, drafts| actions::remove_image(drafts, agent, index));
        }
        PromptTarget::Field(field) => {
            cockpit.update_with_drafts(|state, drafts| {
                prompt_box::remove_image(state, drafts, field, index);
            });
        }
    }
}

/// Which Enter submits a page's prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubmitKey {
    /// Enter, or Ctrl+Enter. Shift+Enter adds a line, as in the composer.
    #[default]
    Enter,
    /// Ctrl+Enter or Cmd+Enter alone. Enter adds a line.
    CommandEnter,
}

impl SubmitKey {
    fn submits(self, event: &KeyboardEvent) -> bool {
        let modifiers = event.modifiers();
        if event.key() != Key::Enter || event.is_composing() {
            return false;
        }
        match self {
            Self::Enter => !modifiers.shift() && !modifiers.alt(),
            Self::CommandEnter => modifiers.ctrl() || modifiers.meta(),
        }
    }
}

/// A prompt box. The composer's draws the agent's quotes in `head`, and its own buttons in
/// `tools_start` (after "+") and `tools_end` (after the mic). A task page's draws the images
/// still loading in `head`.
#[component]
pub fn PromptBox(
    target: PromptTarget,
    #[props(into)] placeholder: String,
    #[props(into)] aria_label: Option<String>,
    /// The text area's height in lines before it grows.
    rows: u8,
    /// The composer of an exited agent: its field and mic are off.
    #[props(default)]
    disabled: bool,
    /// A page's field takes the focus as it mounts.
    #[props(default)]
    focus: bool,
    #[props(default)] submit: SubmitKey,
    /// What a page's submit key does, once a dictation into the field stopped.
    #[props(default)]
    on_submit: Option<EventHandler<()>>,
    model: Option<ModelPick>,
    mode: Option<ModePick>,
    /// A request carries the images: the "+" is busy.
    #[props(default)]
    attach_busy: bool,
    /// The images before the draft's, which `head` shows: the labels count after them.
    #[props(default)]
    numbered_after: usize,
    head: Option<Element>,
    tools_start: Option<Element>,
    tools_end: Option<Element>,
) -> Element {
    let cockpit: Cockpit = use_context();
    let features = target.features();
    let images = features
        .images
        .then(|| {
            let drafts = cockpit.drafts.read();
            match target {
                PromptTarget::Composer(agent) => {
                    drafts.draft(agent).map(|draft| draft.images.clone())
                }
                PromptTarget::Field(field) => Some(drafts.prompt(field).images.clone()),
            }
        })
        .flatten()
        .unwrap_or_default();
    // The image is copied at the click alone: the composer renders each second.
    let open_image = move |index: usize| {
        cockpit.update_with_drafts(|state, drafts| {
            let image = match target {
                PromptTarget::Composer(agent) => drafts
                    .draft(agent)
                    .and_then(|draft| draft.images.get(index)),
                PromptTarget::Field(field) => drafts.prompt(field).images.get(index),
            };
            let Some(image) = image.cloned().map(Arc::new) else {
                return;
            };
            match target {
                PromptTarget::Composer(agent) => {
                    chat_images::open_attached_image(state, agent, image)
                }
                PromptTarget::Field(_) => chat_images::open_app_image(state, image),
            }
        });
    };
    let attach = features.images.then(|| {
        rsx! {
            AttachButton { input_id: target.attach_input_id(), target, busy: attach_busy }
        }
    });
    let model = model.map(|pick| rsx! { ModelButton { pick } });
    let mode = mode.map(|pick| rsx! { ModeButton { pick } });
    let thumbnails = rsx! {
        if features.images {
            Attachments { images, target, on_open: open_image, numbered_after }
        }
    };
    match target {
        PromptTarget::Composer(agent) => rsx! {
            div { class: "composer",
                {head}
                {thumbnails}
                VoiceStrip { agent }
                AwayStrip { agent }
                ComposerField { agent, placeholder, aria_label, rows, disabled }
                div { class: "composer-tools",
                    {attach}
                    {tools_start}
                    {model}
                    span { class: "spacer" }
                    {mode}
                    MicButton { agent, exited: disabled }
                    {tools_end}
                }
            }
        },
        PromptTarget::Field(field) => {
            let (palette_open, slash_button) = {
                let drafts = cockpit.drafts.read();
                let open = features.palette && drafts.prompt(field).palette.is_some();
                let lacks = field_palette::lacks_commands(
                    &cockpit.state.read(),
                    &drafts,
                    Field::Prompt(field),
                );
                (open, features.slash_button && !lacks)
            };
            rsx! {
                div { class: "prompt-box",
                    {head}
                    {thumbnails}
                    PageField { field, placeholder, aria_label, rows, focus, submit, on_submit, features }
                    // After the field, so that Shift+Tab goes back to the field before it rather
                    // than to a row.
                    if palette_open {
                        FieldPalette { field: Field::Prompt(field) }
                    }
                    if features.dictation {
                        FieldWordsRow { to: Destination::Prompt(field), clip_id: words_clip_id(field) }
                    }
                    div { class: "prompt-tools",
                        {attach}
                        if slash_button {
                            button {
                                class: if palette_open { "icon-button small active" } else { "icon-button small" },
                                aria_label: "Commands and skills",
                                title: "Commands and skills (/)",
                                // The field keeps the focus: its blur would close the palette.
                                onmousedown: move |event| event.prevent_default(),
                                onclick: move |_| toggle_slash(cockpit, field),
                                Icon { kind: IconKind::Slash, size: 16 }
                            }
                        }
                        {tools_start}
                        {model}
                        span { class: "spacer" }
                        {mode}
                        if features.dictation {
                            FieldMic { to: Destination::Prompt(field) }
                        }
                        {tools_end}
                    }
                }
            }
        }
    }
}

/// The "/" button of a page's prompt: it starts a "/" word at the end of the text, which opens the
/// palette as typing it would, or closes the palette that is open.
fn toggle_slash(cockpit: Cockpit, field: PromptField) {
    let palette = Field::Prompt(field);
    let id = prompt_field_id(field);
    if cockpit.with_drafts(|_, drafts| field_palette::dismiss(drafts, palette)) {
        bridge::focus_field(&id);
        return;
    }
    let text = cockpit.with_drafts(|_, drafts| {
        let text = &mut drafts.prompt_mut(field).text;
        if !text.is_empty() && !text.ends_with(char::is_whitespace) {
            text.push(' ');
        }
        text.push('/');
        text.clone()
    });
    bridge::set_field_text_at(&id, text, None);
    bridge::focus_field_at_end(&id);
    open_on_typed_word(cockpit, palette);
}

/// The composer's text area. It is not bound to the draft, whose renders can lag behind typing:
/// it takes the draft's text only when another agent shows or the app changes the draft. The
/// page's script takes its keys and sends its text with the agent, and keeps one undo history
/// per agent.
#[component]
fn ComposerField(
    agent: AgentId,
    placeholder: String,
    aria_label: Option<String>,
    rows: u8,
    disabled: bool,
) -> Element {
    let cockpit: Cockpit = use_context();
    let shown = use_memo(move || {
        let selected = cockpit.state.read().ui.selected;
        let writes = selected.map(|agent| cockpit.drafts.read().composer_writes(agent));
        (selected, writes)
    });
    use_effect(move || {
        let (agent, _) = shown();
        let (text, caret) = agent
            .and_then(|agent| {
                let drafts = cockpit.drafts.peek();
                let caret = drafts.written_caret(agent);
                drafts.draft(agent).map(|draft| (draft.text.clone(), caret))
            })
            .unwrap_or_default();
        bridge::set_field_text_at(COMPOSER_ID, text, caret);
    });
    rsx! {
        textarea {
            id: COMPOSER_ID,
            class: "composer-input",
            "data-agent": "{agent.get()}",
            rows: "{rows}",
            aria_label,
            placeholder,
            disabled,
        }
    }
}

/// A page's text area. It starts from the draft, then follows the keyboard alone: a render that
/// lags behind typing would put an older text back. While its "/" palette is open, the keys move
/// in it, Enter and Tab insert its command, and Esc closes it alone.
#[component]
fn PageField(
    field: PromptField,
    placeholder: String,
    aria_label: Option<String>,
    rows: u8,
    focus: bool,
    submit: SubmitKey,
    on_submit: Option<EventHandler<()>>,
    features: Features,
) -> Element {
    let cockpit: Cockpit = use_context();
    let voice: VoiceDesk = use_context();
    let id = prompt_field_id(field);
    let focus_id = id.clone();
    let seed = use_hook(|| cockpit.drafts.peek().prompt(field).text.clone());
    let palette = Field::Prompt(field);
    let send = move || {
        if features.dictation && stop_dictation_first(voice, |to| to == Destination::Prompt(field))
        {
            return;
        }
        if let Some(on_submit) = on_submit {
            on_submit.call(());
        }
    };
    // A held Enter's repeats submit nothing: the press may have stopped a dictation, whose words
    // come in while the key is still down.
    let submit_key = move |event: &KeyboardEvent| {
        if submit.submits(event) {
            event.prevent_default();
            if !event.is_auto_repeating() {
                send();
            }
        }
    };
    let key_id = id.clone();
    let onkeydown = move |event: KeyboardEvent| {
        let key = palette_key_of(&event).filter(|_| features.palette);
        let Some(key) = key else {
            return submit_key(&event);
        };
        if event.is_composing() {
            return;
        }
        // Where Enter adds a line, a "/" word at the end of the text must not take a key typed
        // elsewhere in the text: the palette waits for the page script's message.
        if key != PaletteKey::Escape && submit == SubmitKey::Enter {
            open_on_typed_word(cockpit, palette);
        }
        if cockpit.drafts.peek().prompt(field).palette.is_none() {
            return submit_key(&event);
        }
        let submits = press_in_palette(cockpit, palette, key, &key_id);
        // An Enter the palette leaves adds a line where Ctrl+Enter submits.
        if submits && submit == SubmitKey::CommandEnter {
            return;
        }
        event.prevent_default();
        if submits {
            send();
        }
    };
    rsx! {
        textarea {
            id: "{id}",
            class: "prompt-input",
            rows: "{rows}",
            aria_label,
            placeholder,
            initial_value: "{seed}",
            // The page's script sends the text with the caret, for the palette.
            "data-prompt": features.palette.then_some("true"),
            // The talk key dictates here.
            "data-dictates": features.dictation.then_some("true"),
            onmounted: move |_| {
                if focus {
                    bridge::focus_field_at_end(&focus_id);
                }
            },
            oninput: move |event: FormEvent| cockpit.with_drafts(|_, drafts| drafts.prompt_mut(field).text = event.value()),
            onkeydown,
            onblur: move |_| {
                if features.palette {
                    cockpit.with_drafts(|_, drafts| field_palette::close(drafts, palette));
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::machine::MachineId;
    use cockpit_app::state::pages::TaskTab;
    use cockpit_app::state::tasks::TaskKey;
    use cockpit_protocol::TaskId;

    use super::*;

    /// Two task pages may show at once, one in each dock or in a window: each has ids of its own.
    #[test]
    fn two_task_prompts_have_ids_of_their_own() {
        let saved = PromptField::Task(TaskTab::Saved(TaskKey {
            machine: MachineId::new(2),
            task: TaskId::new(7),
        }));
        let new = PromptField::Task(TaskTab::New);
        let ids = |field: PromptField| {
            let target = PromptTarget::Field(field);
            [
                prompt_field_id(field),
                target.attach_input_id(),
                words_clip_id(field),
            ]
        };

        let (saved_ids, new_ids) = (ids(saved), ids(new));

        assert_eq!(
            saved_ids,
            [
                "task-prompt-page-task-2-7",
                "task-attach-input-page-task-2-7",
                "task-voice-page-task-2-7"
            ]
        );
        assert_eq!(
            new_ids,
            [
                "task-prompt-page-task-new",
                "task-attach-input-page-task-new",
                "task-voice-page-task-new"
            ]
        );
    }

    /// A paste goes to the prompt of the page it happened in, when that prompt takes images.
    #[test]
    fn a_paste_goes_to_its_pages_prompt_when_it_takes_images() {
        let task = PageKey::Task(TaskTab::New).to_page();
        let new_agent = PageKey::NewAgent.to_page();
        let settings = PageKey::Settings.to_page();

        assert_eq!(
            pasted_into(&task),
            Some(PromptTarget::Field(PromptField::Task(TaskTab::New)))
        );
        assert_eq!(
            pasted_into(&new_agent),
            Some(PromptTarget::Field(PromptField::NewAgent))
        );
        assert_eq!(pasted_into(&settings), None);
    }

    /// The composer turns every feature on.
    #[test]
    fn the_composer_has_every_feature() {
        let composer = PromptTarget::Composer(AgentId::new(1)).features();

        assert_eq!(
            composer,
            Features {
                images: true,
                palette: true,
                dictation: true,
                slash_button: false
            }
        );
    }

    #[test]
    fn the_shown_page_tells_which_prompt_dictates() {
        use cockpit_app::state::pages::{self, Page};
        use cockpit_app::state::{NewAgentForm, SettingsView};

        let mut state = AppState::new();
        let none = dictating_prompt_shown(&state);
        state.ui.pages.open(Page::NewAgent(NewAgentForm::default()));
        let new_agent = dictating_prompt_shown(&state);
        state.ui.pages.open(Page::Settings(SettingsView::default()));
        let covered = dictating_prompt_shown(&state);
        pages::show(&mut state, PageKey::NewAgent);

        assert!(!none);
        assert!(new_agent);
        assert!(!covered, "Settings took its place in the dock");
        assert!(dictating_prompt_shown(&state));
    }
}
