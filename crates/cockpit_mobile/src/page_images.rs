//! The images the page draws. The page loads each from the app by its address, so that it holds
//! the image once and no message to it carries the bytes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use cockpit_protocol::Image;

/// The scheme of the addresses, which the renderer sends to the app.
pub const SCHEME: &str = "yetack-images";

/// The images that have an address. An image leaves with the last component that draws it. The web
/// view asks for one on a thread of its own.
#[derive(Debug, Clone, Default)]
pub struct PageImages(Arc<Mutex<Addressed>>);

#[derive(Debug, Default)]
struct Addressed {
    images: BTreeMap<u64, Weak<Image>>,
    last: u64,
}

impl PageImages {
    /// The address the page loads `image` from, for as long as the caller holds it. `None` after a
    /// panic that held the lock: the image then does not show.
    pub fn address(&self, image: &Arc<Image>) -> Option<String> {
        let mut addressed = self.0.lock().ok()?;
        let known = addressed
            .images
            .iter()
            .find(|(_, held)| Weak::as_ptr(held) == Arc::as_ptr(image))
            .map(|(id, _)| *id);
        let id = known.unwrap_or_else(|| {
            addressed.images.retain(|_, held| held.strong_count() > 0);
            addressed.last = addressed.last.saturating_add(1);
            let id = addressed.last;
            addressed.images.insert(id, Arc::downgrade(image));
            id
        });
        // The web views of Windows and Android know no scheme but the web's: the renderer takes
        // the app's as a host there.
        Some(if cfg!(target_os = "android") {
            format!("https://{SCHEME}.localhost/{id}")
        } else if cfg!(windows) {
            format!("http://{SCHEME}.localhost/{id}")
        } else {
            format!("{SCHEME}://localhost/{id}")
        })
    }

    /// The image at `path`, the end of an address.
    pub fn at(&self, path: &str) -> Option<Arc<Image>> {
        let id: u64 = path.strip_prefix('/')?.parse().ok()?;
        let addressed = self.0.lock().ok()?;
        addressed.images.get(&id)?.upgrade()
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{Base64, ImageMediaType};

    use super::*;

    fn image(name: &str) -> Arc<Image> {
        Arc::new(Image {
            media_type: ImageMediaType::Png,
            data: Base64::encode(name.as_bytes()),
        })
    }

    /// The part of `address` that the app gets with a request.
    fn path(address: &str) -> &str {
        &address[address.rfind('/').unwrap()..]
    }

    #[test]
    fn an_image_keeps_its_address_and_another_has_its_own() {
        let images = PageImages::default();
        let (before, after) = (image("before"), image("after"));

        let address = images.address(&before).unwrap();
        let other = images.address(&after).unwrap();

        assert_eq!(
            images.address(&Arc::clone(&before)).as_ref(),
            Some(&address)
        );
        assert_eq!(images.at(path(&address)), Some(before));
        assert_eq!(images.at(path(&other)), Some(after));
    }

    #[test]
    fn an_image_nothing_draws_any_more_is_gone_and_its_address_names_no_other() {
        let images = PageImages::default();
        let before = image("before");
        let address = images.address(&before).unwrap();

        drop(before);
        let after = image("after");
        let other = images.address(&after).unwrap();

        assert_eq!(images.at(path(&address)), None);
        assert_ne!(other, address);
        assert_eq!(images.0.lock().unwrap().images.len(), 1);
    }

    #[test]
    fn a_path_that_names_no_image_finds_none() {
        let images = PageImages::default();
        let shown = image("shown");
        images.address(&shown);

        for path in ["", "/", "1", "/2", "/-1", "/1/2", "/../1", "/one"] {
            assert_eq!(images.at(path), None, "{path}");
        }
    }
}
