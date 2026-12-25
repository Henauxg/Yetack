//! The images the chat and the composer show, shared so that no draw copies their bytes.

use std::sync::Arc;

use cockpit_app::state::sending::{SendingId, SendingPlace};
use cockpit_app::state::{AppState, Drafts};
use cockpit_protocol::{AgentId, Image, ItemBody, ItemId};

/// Whose message is being written, which the images picked join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessageTo {
    Agent(AgentId),
    /// The first message of the new agent form.
    NewAgent,
}

/// The images of the message being written.
pub fn written(drafts: &Drafts, to: MessageTo) -> &[Image] {
    match to {
        MessageTo::Agent(agent) => drafts
            .draft(agent)
            .map_or(&[][..], |draft| draft.images.as_slice()),
        MessageTo::NewAgent => &drafts.new_agent.prompt.images,
    }
}

/// The images of the message `item`, in its order.
pub fn sent(state: &AppState, agent: AgentId, item: ItemId) -> Vec<Arc<Image>> {
    let item = state
        .agents
        .get(&agent)
        .and_then(|entry| entry.transcript.get(item));
    match item.map(|item| &item.body) {
        Some(ItemBody::UserMessage(message)) => {
            message.images.iter().cloned().map(Arc::new).collect()
        }
        _ => Vec::new(),
    }
}

/// The images of the message `id` on its way.
pub fn on_its_way(state: &AppState, agent: AgentId, id: SendingId) -> Vec<Arc<Image>> {
    let Some(entry) = state.agents.get(&agent) else {
        return Vec::new();
    };
    let mut on_their_way = entry.sending.in_place(SendingPlace::Chat);
    on_their_way
        .find(|prompt| prompt.id == id)
        .map(|prompt| prompt.images.iter().cloned().map(Arc::new).collect())
        .unwrap_or_default()
}

/// An image of the message being written, as its line in the composer shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// Names its line while the lines around it come and go.
    pub id: u32,
    pub image: Arc<Image>,
    /// Its place in the message, from 1, which its line says.
    pub number: usize,
    /// The message no longer holds it: its line folds away.
    pub leaving: bool,
    /// The composer opened with it: its line does not unfold.
    pub opened_with: bool,
}

/// The composer's image lines, which follow the draft.
#[derive(Debug, Default)]
pub struct Attachments {
    lines: Vec<Attachment>,
    next_id: u32,
    followed: bool,
}

impl Attachments {
    pub fn lines(&self) -> &[Attachment] {
        &self.lines
    }

    /// Takes the draft's `images`, which change by one that leaves or by some at the end. Returns
    /// the ids of the lines that start to leave, for `forget` once their exit played.
    pub fn follow(&mut self, images: &[Image]) -> Vec<u32> {
        let mut left = Vec::new();
        let mut numbered = (1..).zip(images).peekable();
        for line in self.lines.iter_mut().filter(|line| !line.leaving) {
            match numbered.next_if(|(_, image)| *line.image == **image) {
                Some((number, _)) => line.number = number,
                None => {
                    line.leaving = true;
                    left.push(line.id);
                }
            }
        }
        for (number, image) in numbered {
            self.lines.push(Attachment {
                id: self.next_id,
                image: Arc::new(image.clone()),
                number,
                leaving: false,
                opened_with: !self.followed,
            });
            self.next_id = self.next_id.wrapping_add(1);
        }
        self.followed = true;
        left
    }

    /// Drops the lines whose exit played.
    pub fn forget(&mut self, left: &[u32]) {
        self.lines.retain(|line| !left.contains(&line.id));
    }
}

#[cfg(test)]
mod tests {
    use cockpit_app::sample::{self, item};
    use cockpit_app::state::fixtures::{state_with, summary};
    use cockpit_app::state::{Drafts, actions};
    use cockpit_protocol::{AgentStatus, Base64, ImageMediaType, PromptDelivery, TranscriptItem};

    use super::*;
    use crate::waiting_view;

    fn image(name: &str) -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(name.as_bytes()),
        }
    }

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn message(images: Vec<Image>) -> TranscriptItem {
        let mut body = sample::user("It says:");
        if let ItemBody::UserMessage(sent) = &mut body {
            sent.images = images;
        }
        item(1, None, body)
    }

    #[test]
    fn a_message_on_its_way_shows_its_images() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let mut drafts = Drafts::default();
        drafts.draft_mut(agent()).images = vec![image("before")];
        let delivery = PromptDelivery::Steer;
        actions::send_prompt(&mut state, &mut drafts, agent(), None, delivery);
        let id = waiting_view::on_their_way(&state, agent())[0].id;

        let shown = on_its_way(&state, agent(), id);

        assert_eq!(shown, [Arc::new(image("before"))]);
        assert!(on_its_way(&state, AgentId::new(2), id).is_empty());
    }

    #[test]
    fn a_message_shows_its_images_in_order() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let entry = state.agents.get_mut(&agent()).unwrap();
        entry
            .transcript
            .append(message(vec![image("before"), image("after")]));

        let shown = sent(&state, agent(), ItemId::new(1));

        assert_eq!(shown, [Arc::new(image("before")), Arc::new(image("after"))]);
        assert!(sent(&state, agent(), ItemId::new(2)).is_empty());
    }

    fn numbers(attachments: &Attachments) -> Vec<(u32, usize, bool)> {
        attachments
            .lines()
            .iter()
            .map(|line| (line.id, line.number, line.leaving))
            .collect()
    }

    #[test]
    fn a_removed_image_leaves_and_the_ones_after_it_are_numbered_again() {
        let mut attachments = Attachments::default();
        attachments.follow(&[image("a"), image("b"), image("c")]);
        let kept = Arc::clone(&attachments.lines()[2].image);

        let left = attachments.follow(&[image("a"), image("c")]);

        assert_eq!(left, [1]);
        assert_eq!(
            numbers(&attachments),
            [(0, 1, false), (1, 2, true), (2, 2, false)]
        );
        assert!(
            Arc::ptr_eq(&kept, &attachments.lines()[2].image),
            "an image that stays is not copied"
        );
        attachments.forget(&left);
        assert_eq!(numbers(&attachments), [(0, 1, false), (2, 2, false)]);
    }

    /// A send empties the message, and a refused one puts its images back.
    #[test]
    fn images_put_back_while_their_lines_leave_get_new_lines() {
        let mut attachments = Attachments::default();
        attachments.follow(&[image("a")]);

        let left = attachments.follow(&[]);
        attachments.follow(&[image("a")]);
        attachments.forget(&left);

        assert_eq!(numbers(&attachments), [(1, 1, false)]);
    }

    #[test]
    fn only_an_image_attached_after_the_composer_opened_unfolds() {
        let mut attachments = Attachments::default();
        attachments.follow(&[image("a")]);
        attachments.follow(&[image("a"), image("a")]);

        let opened_with: Vec<bool> = attachments
            .lines()
            .iter()
            .map(|line| line.opened_with)
            .collect();

        assert_eq!(opened_with, [true, false]);
    }
}
