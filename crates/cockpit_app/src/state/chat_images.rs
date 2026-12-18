//! The images a message shows, from a Markdown image of a file. The daemon sends each one as it
//! sends a file to the file view (`agent.read_file`), and decides which files it reads. An agent
//! keeps the images on screen, and its last [`KEPT`] others, so that the chat does not ask again
//! for those it shows.
//!
//! Each message reads its own copy: agents often write a new picture over the same path, such as
//! a screenshot, and a later message showing that path is about the new one. A message keeps the
//! copy it first read while it is kept.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use cockpit_protocol::{
    AgentId, IgnoredSearch, Image, ImageMediaType, ItemId, PathOrigin, ReadFileParams, Request,
};
use image::metadata::Orientation;
use image::{ImageFormat, ImageReader};

use super::app_state::{AgentEntry, AppState, Loadable};
use super::pages::{self, Page};
use super::requests::{Outgoing, Purpose};
use super::ui_state::ImageView;
use crate::machine::MachineId;

/// An image is up to 8 MiB: a few dozen would hold hundreds of megabytes.
const KEPT: usize = 16;

/// An image file as one message shows it: `item` is the chat's message, `None` for text outside
/// the chat, such as a plan, which shares one copy per path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageKey {
    item: Option<ItemId>,
    path: PathBuf,
}

impl ImageKey {
    pub fn new(item: Option<ItemId>, path: PathBuf) -> Self {
        Self { item, path }
    }
}

/// An image the agent's messages show.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptImage {
    key: ImageKey,
    image: Loadable<ChatImage>,
    /// The places on screen that show it.
    shown: usize,
}

/// A loaded image, shared so that a view can hold it without a copy.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatImage {
    pub image: Arc<Image>,
    /// Read from the file's header as it arrives, so that the chat gives the image its room before
    /// the web view decodes it. `None` when the header does not read.
    pub size: Option<ImageSize>,
}

impl ChatImage {
    pub fn new(image: Image) -> Self {
        let size = image_size(&image);
        Self {
            image: Arc::new(image),
            size,
        }
    }
}

/// An image's size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

/// The size the web view draws the image at, from the file's header, without decoding its
/// pixels. The web view turns an image as its Exif data says, as a phone's photo needs.
fn image_size(image: &Image) -> Option<ImageSize> {
    use image::ImageDecoder as _;

    let bytes = image.data.decode().ok()?;
    let format = match image.media_type {
        ImageMediaType::Png => ImageFormat::Png,
        ImageMediaType::Jpeg => ImageFormat::Jpeg,
        ImageMediaType::Gif => ImageFormat::Gif,
        ImageMediaType::Webp => ImageFormat::WebP,
    };
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let turned = matches!(
        decoder.orientation().ok()?,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let (width, height) = if turned {
        (height, width)
    } else {
        (width, height)
    };
    (width > 0 && height > 0).then_some(ImageSize { width, height })
}

/// The image of `key` in the agent's messages, once a message asked for it.
pub fn image(state: &AppState, agent: AgentId, key: &ImageKey) -> Option<Loadable<ChatImage>> {
    let entry = state.agents.get(&agent)?;
    entry
        .images
        .iter()
        .find(|kept| kept.key == *key)
        .map(|kept| kept.image.clone())
}

/// A place on screen shows the image: the next requests ask the daemon for it, once.
pub fn show(state: &mut AppState, agent: AgentId, key: &ImageKey) {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return;
    };
    let index = entry.images.iter().position(|kept| kept.key == *key);
    let mut kept = index
        .and_then(|index| entry.images.remove(index))
        .unwrap_or_else(|| KeptImage {
            key: key.clone(),
            image: Loadable::NotRequested,
            shown: 0,
        });
    kept.shown = kept.shown.saturating_add(1);
    entry.images.push_back(kept);
    drop_hidden(entry);
}

/// A place on screen no longer shows the image. One that failed goes, so that showing it again
/// asks again.
pub fn hide(state: &mut AppState, agent: AgentId, key: &ImageKey) {
    let Some(entry) = state.agents.get_mut(&agent) else {
        return;
    };
    let Some(index) = entry.images.iter().position(|kept| kept.key == *key) else {
        return;
    };
    let Some(kept) = entry.images.get_mut(index) else {
        return;
    };
    kept.shown = kept.shown.saturating_sub(1);
    if kept.shown == 0 && matches!(kept.image, Loadable::Failed(_)) {
        entry.images.remove(index);
    }
    drop_hidden(entry);
}

/// Drops the oldest images no place shows, beyond [`KEPT`].
fn drop_hidden(entry: &mut AgentEntry) {
    let mut hidden = entry.images.iter().filter(|kept| kept.shown == 0).count();
    while hidden > KEPT {
        let Some(oldest) = entry.images.iter().position(|kept| kept.shown == 0) else {
            return;
        };
        entry.images.remove(oldest);
        hidden -= 1;
    }
}

/// Asks for the agent's images that no request asked for yet.
pub(super) fn requests(entry: &mut AgentEntry, agent: AgentId, requests: &mut Vec<Outgoing>) {
    for kept in &mut entry.images {
        if kept.image == Loadable::NotRequested {
            kept.image = Loadable::Loading;
            let key = kept.key.clone();
            requests.push(Outgoing {
                request: Request::AgentReadFile(ReadFileParams {
                    agent,
                    path: key.path.clone(),
                    ignored: IgnoredSearch::Quick,
                    origin: PathOrigin::Text,
                }),
                purpose: Purpose::ChatImage { agent, key },
                to: MachineId::of(agent),
            });
        }
    }
}

/// The daemon's answer for the image: the image, or the sentence that says why it cannot show.
pub(super) fn answered(
    state: &mut AppState,
    agent: AgentId,
    key: &ImageKey,
    answer: Result<Image, String>,
) {
    let held = state
        .agents
        .get_mut(&agent)
        .and_then(|entry| entry.images.iter_mut().find(|kept| kept.key == *key));
    if let Some(kept) = held {
        kept.image = match answer {
            Ok(image) => Loadable::Loaded(ChatImage::new(image)),
            Err(message) => Loadable::Failed(message),
        };
    }
}

/// Shows the image file in a tab of the agent, from a message or the file view.
pub fn open_full_view(state: &mut AppState, agent: AgentId, path: PathBuf, image: Arc<Image>) {
    open(state, agent, Some(path), image);
}

/// Shows an image attached to a message in a tab of the agent.
pub fn open_attached_image(state: &mut AppState, agent: AgentId, image: Arc<Image>) {
    open(state, agent, None, image);
}

/// Shows an image of an app page, such as a task's, in a tab of its own.
pub fn open_app_image(state: &mut AppState, image: Arc<Image>) {
    let view = ImageView {
        agent: None,
        path: None,
        image,
    };
    pages::open(state, Page::Image(view));
}

/// The page is the agent's, which shows only while the agent does: a pop-out window may show
/// another agent's file than the main window.
fn open(state: &mut AppState, agent: AgentId, path: Option<PathBuf>, image: Arc<Image>) {
    if state.ui.selected != Some(agent) && state.agents.contains_key(&agent) {
        super::actions::select_agent(state, agent);
    }
    let view = ImageView {
        agent: Some(agent),
        path,
        image,
    };
    pages::open(state, Page::Image(view));
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{AgentStatus, Base64, ImageMediaType, ItemId};

    use super::*;
    use crate::state::Popover;
    use crate::state::docks::Dock;
    use crate::state::fixtures::{state_with, summary};

    #[test]
    fn an_attached_image_opens_in_a_tab_of_its_agent_without_a_file() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);

        open_attached_image(&mut state, agent(), Arc::new(png()));

        let key = state.ui.pages.focused().unwrap();
        assert_eq!(key.agent(), Some(agent()));
        assert_eq!(
            state.ui.pages.get(&key),
            Some(&Page::Image(ImageView {
                agent: Some(agent()),
                path: None,
                image: Arc::new(png()),
            }))
        );
    }

    /// A pop-out window shows the file of another agent than the main window.
    #[test]
    fn an_image_of_another_agents_file_shows_with_that_agent() {
        let mut state = state_with(vec![
            summary(1, AgentStatus::Idle),
            summary(2, AgentStatus::Idle),
        ]);
        state.ui.selected = Some(agent());
        let other = AgentId::new(2);

        open_full_view(
            &mut state,
            other,
            PathBuf::from("/tmp/a.png"),
            Arc::new(png()),
        );

        let key = state.ui.pages.focused().unwrap();
        assert_eq!(key.agent(), Some(other));
        assert_eq!(state.ui.selected, Some(other));
        assert_eq!(pages::shown_page(&state, Dock::Side), Some(key));
    }

    #[test]
    fn a_tasks_image_opens_in_a_tab_of_no_agent() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);

        open_app_image(&mut state, Arc::new(png()));

        let key = state.ui.pages.focused().unwrap();
        assert_eq!(key.agent(), None);
        assert_eq!(pages::shown_page(&state, Dock::Side), Some(key));
    }

    #[test]
    fn an_image_opens_over_a_popover_and_esc_leaves_its_tab() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        state.ui.popover = Some(Popover::Load);
        let path = PathBuf::from("/tmp/shots/mockup.png");

        open_full_view(&mut state, agent(), path.clone(), Arc::new(png()));
        let key = state.ui.pages.focused().unwrap();
        let opened = state.ui.pages.get(&key).cloned();
        state.ui.close_overlays();

        assert_eq!(state.ui.popover, None);
        assert_eq!(
            opened,
            Some(Page::Image(ImageView {
                agent: Some(agent()),
                path: Some(path),
                image: Arc::new(png()),
            }))
        );
        assert!(state.ui.pages.contains(&key));
    }

    fn agent() -> AgentId {
        AgentId::new(1)
    }

    fn png() -> Image {
        Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgo=".to_owned()),
        }
    }

    fn asked(state: &mut AppState) -> Vec<Outgoing> {
        let mut asked = Vec::new();
        if let Some(entry) = state.agents.get_mut(&agent()) {
            requests(entry, agent(), &mut asked);
        }
        asked
    }

    #[test]
    fn an_image_is_asked_for_once_and_then_shown() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let path = PathBuf::from("/tmp/shots/mockup.png");
        let key = ImageKey::new(Some(ItemId::new(7)), path.clone());

        show(&mut state, agent(), &key);
        show(&mut state, agent(), &key);
        let first = asked(&mut state);
        let second = asked(&mut state);
        answered(&mut state, agent(), &key, Ok(png()));

        assert!(matches!(
            first.as_slice(),
            [Outgoing {
                request: Request::AgentReadFile(ReadFileParams { path: asked, .. }),
                ..
            }] if *asked == path
        ));
        assert!(second.is_empty());
        assert_eq!(
            image(&state, agent(), &key),
            Some(Loadable::Loaded(ChatImage::new(png())))
        );
    }

    #[test]
    fn a_refused_image_keeps_the_daemons_sentence_and_is_asked_again_once_hidden() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let path = PathBuf::from("/etc/secret.png");
        let key = ImageKey::new(None, path);
        show(&mut state, agent(), &key);
        asked(&mut state);

        answered(&mut state, agent(), &key, Err("Not readable".to_owned()));
        let refused = image(&state, agent(), &key);
        hide(&mut state, agent(), &key);
        show(&mut state, agent(), &key);

        assert_eq!(refused, Some(Loadable::Failed("Not readable".to_owned())));
        assert_eq!(asked(&mut state).len(), 1);
    }

    /// The size comes from the header, and a header that does not read gives none.
    #[test]
    fn an_image_reads_its_size_from_its_header() {
        let mut file = Cursor::new(Vec::new());
        image::RgbaImage::new(900, 60)
            .write_to(&mut file, ImageFormat::Png)
            .unwrap();
        let wide = Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(&file.into_inner()),
        };
        let mislabelled = Image {
            media_type: ImageMediaType::Jpeg,
            data: wide.data.clone(),
        };

        assert_eq!(
            ChatImage::new(wide).size,
            Some(ImageSize {
                width: 900,
                height: 60
            })
        );
        assert_eq!(ChatImage::new(mislabelled).size, None);
        assert_eq!(ChatImage::new(png()).size, None, "a header cut short");
    }

    /// A photo stored on its side, with Exif data that turns it, as a phone writes it: the web
    /// view draws it turned, so its size is the turned one.
    #[test]
    fn a_photo_turned_by_its_exif_data_reads_turned() {
        use image::codecs::jpeg::JpegEncoder;
        use image::{ExtendedColorType, ImageEncoder as _, RgbImage};

        // A TIFF header, big endian, then one entry: the orientation (0x0112), a short, 6 for a
        // quarter turn clockwise.
        let exif = vec![
            0x4d, 0x4d, 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0,
            0,
        ];
        let mut file = Vec::new();
        let mut encoder = JpegEncoder::new(&mut file);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(
                RgbImage::new(40, 30).as_raw(),
                40,
                30,
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        let photo = Image {
            media_type: ImageMediaType::Jpeg,
            data: Base64::encode(&file),
        };

        assert_eq!(
            ChatImage::new(photo).size,
            Some(ImageSize {
                width: 30,
                height: 40
            })
        );
    }

    /// A chat that shows more images than are kept still shows each of them.
    #[test]
    fn the_images_on_screen_stay_and_only_the_last_others_are_kept() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let path =
            |index: usize| ImageKey::new(None, PathBuf::from(format!("/tmp/shots/{index}.png")));

        for index in 0..=KEPT {
            show(&mut state, agent(), &path(index));
        }
        let all_shown = (0..=KEPT).all(|index| image(&state, agent(), &path(index)).is_some());
        for index in 0..=KEPT {
            hide(&mut state, agent(), &path(index));
        }

        assert!(all_shown);
        assert_eq!(image(&state, agent(), &path(0)), None);
        assert!(image(&state, agent(), &path(1)).is_some());
        assert!(image(&state, agent(), &path(KEPT)).is_some());
    }

    /// The agent wrote a new screenshot over the same file between two messages.
    #[test]
    fn each_message_reads_its_own_copy_of_a_path() {
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        let path = PathBuf::from("/tmp/shots/screen.png");
        let first = ImageKey::new(Some(ItemId::new(3)), path.clone());
        let later = ImageKey::new(Some(ItemId::new(9)), path.clone());
        let new_png = Image {
            media_type: ImageMediaType::Png,
            data: Base64::new("iVBORw0KGgoAAAA=".to_owned()),
        };
        show(&mut state, agent(), &first);
        asked(&mut state);
        answered(&mut state, agent(), &first, Ok(png()));

        show(&mut state, agent(), &later);
        let again = asked(&mut state);
        answered(&mut state, agent(), &later, Ok(new_png.clone()));

        assert_eq!(again.len(), 1);
        assert_eq!(
            image(&state, agent(), &first),
            Some(Loadable::Loaded(ChatImage::new(png())))
        );
        assert_eq!(
            image(&state, agent(), &later),
            Some(Loadable::Loaded(ChatImage::new(new_png)))
        );
    }
}
