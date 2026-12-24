//! The prompt of a page, which the shared prompt box edits: the new agent page's first message
//! and a scheduled task's prompt. Each keeps its own draft: its text, its images and its "/"
//! palette. The composer's prompt is the agent's `Draft`.

use cockpit_protocol::Image;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::actions::ImageTooLarge;
use super::app_state::AppState;
use super::drafts::Drafts;
use super::field_palette::OpenPalette;
use super::pages::{PageKey, TaskTab};
use super::tasks;
use super::ui_state::NewAgentTab;

/// A page's prompt. The page script names it by its page's key (`PageKey::to_page`), which tells
/// two task pages apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PromptField {
    /// The new agent page's first message.
    NewAgent,
    /// A scheduled task's prompt.
    Task(TaskTab),
}

impl PromptField {
    /// The page the prompt is on.
    pub fn page(self) -> PageKey {
        match self {
            Self::NewAgent => PageKey::NewAgent,
            Self::Task(tab) => PageKey::Task(tab),
        }
    }

    /// The prompt of `page`, when it has one.
    pub fn of_page(page: PageKey) -> Option<Self> {
        match page {
            PageKey::NewAgent => Some(Self::NewAgent),
            PageKey::Task(tab) => Some(Self::Task(tab)),
            PageKey::Settings
            | PageKey::Profiles
            | PageKey::Machines
            | PageKey::Image { .. }
            | PageKey::AgentMap(_)
            | PageKey::Relocate(_) => None,
        }
    }

    /// The prompt of the page the page script names.
    pub fn of_page_name(name: &str) -> Option<Self> {
        PageKey::from_page(name).and_then(Self::of_page)
    }

    /// Whether its page is open.
    pub fn is_open(self, state: &AppState) -> bool {
        match self {
            Self::NewAgent => state.ui.pages.new_agent().is_some(),
            Self::Task(tab) => state.ui.pages.task(tab).is_some(),
        }
    }
}

impl Serialize for PromptField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.page().to_page())
    }
}

impl<'de> Deserialize<'de> for PromptField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::of_page_name(&name)
            .ok_or_else(|| serde::de::Error::custom(format!("no prompt on the page `{name}`")))
    }
}

/// What a page's prompt holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptDraft {
    pub text: String,
    pub images: Vec<Image>,
    /// The "/" palette over the field, while it is open.
    pub palette: Option<OpenPalette>,
    /// The start of the "/" word Esc closed the palette on: it stays closed for that word.
    pub palette_dismissed: Option<usize>,
}

impl PromptDraft {
    pub const EMPTY: Self = Self {
        text: String::new(),
        images: Vec::new(),
        palette: None,
        palette_dismissed: None,
    };
}

impl Drafts {
    pub fn prompt(&self, field: PromptField) -> &PromptDraft {
        match field {
            PromptField::NewAgent => &self.new_agent.prompt,
            PromptField::Task(tab) => &self.task(tab).prompt,
        }
    }

    pub fn prompt_mut(&mut self, field: PromptField) -> &mut PromptDraft {
        match field {
            PromptField::NewAgent => &mut self.new_agent.prompt,
            PromptField::Task(tab) => &mut self.task_mut(tab).prompt,
        }
    }
}

/// Adds an image to `field`'s prompt, unless it is over a prompt's limit. While the page's
/// request is on its way (the start, the save), once the page closed, or while the new agent
/// page shows "Resume a session", the image is ignored.
pub fn add_image(
    state: &mut AppState,
    drafts: &mut Drafts,
    field: PromptField,
    image: Image,
) -> Result<(), ImageTooLarge> {
    match field {
        PromptField::NewAgent => {
            ImageTooLarge::check_added(&drafts.new_agent.prompt.images, &image)?;
            if state
                .ui
                .pages
                .new_agent()
                .is_some_and(|form| form.tab == NewAgentTab::Start && !form.starting)
            {
                drafts.new_agent.prompt.images.push(image);
            }
            Ok(())
        }
        PromptField::Task(tab) => tasks::add_image(state, drafts, tab, image),
    }
}

/// Takes the image at `index` out of `field`'s prompt. While the start is on its way, the new
/// agent page keeps its images: the request already carries them. Once the page closed, the
/// remove is ignored.
pub fn remove_image(state: &mut AppState, drafts: &mut Drafts, field: PromptField, index: usize) {
    match field {
        PromptField::NewAgent => {
            if state.ui.pages.new_agent().is_none_or(|form| form.starting) {
                return;
            }
            let images = &mut drafts.new_agent.prompt.images;
            if index < images.len() {
                images.remove(index);
            }
        }
        PromptField::Task(tab) => tasks::remove_image(state, drafts, tab, index),
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Base64, ImageMediaType, TaskId};

    use super::*;
    use crate::machine::MachineId;
    use crate::state::pages::Page;
    use crate::state::tasks::TaskKey;
    use crate::state::ui_state::NewAgentForm;

    fn image(bytes: &[u8]) -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(bytes),
        }
    }

    /// The page script names a prompt by its page's key, and two task pages apart.
    #[test]
    fn a_prompt_is_named_by_its_page() {
        let saved = PromptField::Task(TaskTab::Saved(TaskKey {
            machine: MachineId::new(2),
            task: TaskId::new(7),
        }));

        let names: Vec<String> = [
            PromptField::NewAgent,
            PromptField::Task(TaskTab::New),
            saved,
        ]
        .iter()
        .map(|field| serde_json::to_value(field).unwrap().to_string())
        .collect();
        let back: PromptField = serde_json::from_str(&names[2]).unwrap();
        let settings: Result<PromptField, _> = serde_json::from_str(r#""page:settings""#);

        assert_eq!(
            names,
            [
                r#""page:new-agent""#,
                r#""page:task-new""#,
                r#""page:task:2:7""#
            ]
        );
        assert_eq!(back, saved);
        assert!(settings.is_err(), "Settings has no prompt");
    }

    #[test]
    fn each_page_keeps_its_own_prompt() {
        let mut drafts = Drafts::default();
        let saved = PromptField::Task(TaskTab::Saved(TaskKey {
            machine: MachineId::new(2),
            task: TaskId::new(7),
        }));

        drafts.prompt_mut(PromptField::NewAgent).text = "Fix the parser".to_owned();
        drafts.prompt_mut(PromptField::Task(TaskTab::New)).text = "Update the deps".to_owned();

        assert_eq!(drafts.new_agent.prompt.text, "Fix the parser");
        assert_eq!(drafts.task(TaskTab::New).prompt.text, "Update the deps");
        assert_eq!(drafts.prompt(saved), &PromptDraft::EMPTY);
    }

    /// The first message takes and drops images while its page is open and has not started the
    /// agent: the start request carries the images it had.
    #[test]
    fn the_new_agent_prompt_changes_its_images_until_the_start_leaves() {
        let mut state = AppState::new();
        let mut drafts = Drafts::default();

        let closed = add_image(&mut state, &mut drafts, PromptField::NewAgent, image(b"a"));
        let closed_count = drafts.new_agent.prompt.images.len();
        state.ui.pages.open(Page::NewAgent(NewAgentForm::default()));
        add_image(&mut state, &mut drafts, PromptField::NewAgent, image(b"b")).unwrap();
        add_image(&mut state, &mut drafts, PromptField::NewAgent, image(b"c")).unwrap();
        remove_image(&mut state, &mut drafts, PromptField::NewAgent, 0);
        remove_image(&mut state, &mut drafts, PromptField::NewAgent, 5);
        if let Some(form) = state.ui.pages.new_agent_mut() {
            form.starting = true;
        }
        add_image(&mut state, &mut drafts, PromptField::NewAgent, image(b"d")).unwrap();
        remove_image(&mut state, &mut drafts, PromptField::NewAgent, 0);

        assert_eq!(closed, Ok(()));
        assert_eq!(closed_count, 0);
        assert_eq!(drafts.new_agent.prompt.images, [image(b"c")]);
    }

    /// The "Resume a session" tab hides the first message: an image pasted there goes nowhere.
    #[test]
    fn the_new_agent_prompt_ignores_an_image_while_the_resume_tab_shows() {
        let mut state = AppState::new();
        let mut drafts = Drafts::default();
        state.ui.pages.open(Page::NewAgent(NewAgentForm {
            tab: NewAgentTab::Resume,
            ..NewAgentForm::default()
        }));

        let added = add_image(&mut state, &mut drafts, PromptField::NewAgent, image(b"a"));

        assert_eq!(added, Ok(()));
        assert_eq!(drafts.new_agent.prompt.images, []);
    }
    /// The first message takes images up to what a start request carries together.
    #[test]
    fn the_new_agent_prompt_refuses_images_over_the_total() {
        let mut state = AppState::new();
        let mut drafts = Drafts::default();
        state.ui.pages.open(Page::NewAgent(NewAgentForm::default()));
        let heavy = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("A".repeat(6 * 1024 * 1024)),
        };

        add_image(
            &mut state,
            &mut drafts,
            PromptField::NewAgent,
            heavy.clone(),
        )
        .unwrap();
        add_image(
            &mut state,
            &mut drafts,
            PromptField::NewAgent,
            heavy.clone(),
        )
        .unwrap();
        let third = add_image(&mut state, &mut drafts, PromptField::NewAgent, heavy);

        assert!(matches!(third, Err(ImageTooLarge::Together { .. })));
        assert_eq!(drafts.new_agent.prompt.images.len(), 2);
    }
}
