//! A client's prompt, as the parts an agent reads.

use acp_protocol::PromptPart;
use cockpit_protocol::Prompt;

use crate::harness::CLEAR_COMMAND;
use crate::harness::acp::AcpLine;

/// Takes the place of an image an agent does not take.
const IMAGE_LEFT_OUT: &str = "(an image, which this agent does not take)";

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AcpPrompt {
    parts: Vec<PromptPart>,
    text: String,
}

impl AcpPrompt {
    pub(crate) fn of_text(text: String) -> Self {
        Self {
            parts: vec![PromptPart::Text { text: text.clone() }],
            text,
        }
    }

    /// Empty for a prompt with images alone.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The parts for an agent that takes images or not.
    pub(crate) fn into_parts(self, takes_images: bool) -> Vec<PromptPart> {
        let parts = self.parts.into_iter();
        parts
            .map(|part| match part {
                PromptPart::Image { .. } if !takes_images => PromptPart::Text {
                    text: IMAGE_LEFT_OUT.to_owned(),
                },
                part => part,
            })
            .collect()
    }

    /// Whether the user asks for a new conversation, which the protocol has no command for.
    pub(crate) fn clears(&self) -> bool {
        self.text.trim_end() == CLEAR_COMMAND && !self.has_images()
    }

    pub(crate) fn has_images(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, PromptPart::Image { .. }))
    }
}

/// The line that sends `prompt`, its images first.
pub(crate) fn prompt_line(prompt: &Prompt) -> Option<AcpLine> {
    let mut parts = Vec::with_capacity(prompt.images.len().saturating_add(1));
    for image in &prompt.images {
        let media_type = serde_json::to_value(image.media_type).ok()?;
        parts.push(PromptPart::Image {
            data: image.data.as_str().to_owned(),
            mime_type: media_type.as_str()?.to_owned(),
        });
    }
    if !prompt.text.is_empty() {
        parts.push(PromptPart::Text {
            text: prompt.text.clone(),
        });
    }
    Some(AcpLine::Prompt(AcpPrompt {
        parts,
        text: prompt.text.clone(),
    }))
}
