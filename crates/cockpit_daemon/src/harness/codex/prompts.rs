//! A client's prompt, as the input Codex reads and as the item that repeats it.

use cockpit_protocol::{Base64, Image, Prompt};
use codex_protocol::UserInput;
use serde_json::Value;

use crate::harness::CLEAR_COMMAND;
use crate::harness::codex::CodexLine;

pub(super) const COMPACT_COMMAND: &str = "/compact";
/// Around the media type of an image in its `data:` address.
const DATA_SCHEME: &str = "data:";
const BASE64_MARK: &str = ";base64,";

/// The request that `prompt` asks for with a command, which Codex would read as text. A command
/// after a space is text for the hub too.
pub(crate) fn command_line(prompt: &Prompt) -> Option<CodexLine> {
    if !prompt.images.is_empty() {
        return None;
    }
    match prompt.text.trim_end() {
        COMPACT_COMMAND => Some(CodexLine::Compact),
        CLEAR_COMMAND => Some(CodexLine::Clear),
        _ => None,
    }
}

/// The line that sends `prompt`, its images first.
pub(crate) fn prompt_line(prompt: &Prompt) -> Option<CodexLine> {
    if let Some(command) = command_line(prompt) {
        return Some(command);
    }
    let mut input = Vec::with_capacity(prompt.images.len() + 1);
    for image in &prompt.images {
        let url = image_url(image)?;
        input.push(UserInput::Image { url });
    }
    if !prompt.text.is_empty() {
        input.push(UserInput::Text {
            text: prompt.text.clone(),
        });
    }
    Some(CodexLine::Prompt(input))
}

/// The text of a prompt, empty for one with images alone.
pub(crate) fn input_text(input: &[UserInput]) -> String {
    let text = input.iter().find_map(|part| match part {
        UserInput::Text { text } => Some(text.clone()),
        UserInput::Image { .. } | UserInput::LocalImage { .. } | UserInput::Skill { .. } => None,
    });
    text.unwrap_or_default()
}

/// The `data:` address that holds the image.
fn image_url(image: &Image) -> Option<String> {
    let media_type = serde_json::to_value(image.media_type).ok()?;
    let media_type = media_type.as_str()?;
    let data = image.data.as_str();
    Some(format!("{DATA_SCHEME}{media_type}{BASE64_MARK}{data}"))
}

/// The image in an address [`image_url`] made.
pub(crate) fn image_of(url: &str) -> Option<Image> {
    let (media_type, data) = url.strip_prefix(DATA_SCHEME)?.split_once(BASE64_MARK)?;
    Some(Image {
        media_type: serde_json::from_value(Value::from(media_type)).ok()?,
        data: Base64::new(data.to_owned()),
    })
}
