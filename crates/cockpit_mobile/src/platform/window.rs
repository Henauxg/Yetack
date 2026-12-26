//! A window of a phone's size, on a computer.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use cockpit_app::render;
use dioxus::desktop::{LogicalSize, WindowBuilder};
use dioxus::{LaunchBuilder, document};

use crate::app::{self, BACKGROUND};
use crate::key::FileKeyStore;
use crate::platform::image_requests;
use crate::startup::Startup;
use crate::ui;

/// The window's title.
const APP_NAME: &str = "Yetack";

/// A common phone's page, in CSS pixels.
const PHONE_SIZE: LogicalSize<f64> = LogicalSize::new(412.0, 915.0);
const SMALLEST_SIZE: LogicalSize<f64> = LogicalSize::new(320.0, 480.0);

const APP_FOLDER: &str = "yetack-mobile";

#[cfg(windows)]
const DATA_HOME_VAR: &str = "LOCALAPPDATA";
#[cfg(windows)]
const HOME_VAR: &str = "USERPROFILE";
#[cfg(windows)]
const DEFAULT_DATA_HOME: &str = r"AppData\Local";

#[cfg(not(windows))]
const DATA_HOME_VAR: &str = "XDG_DATA_HOME";
#[cfg(not(windows))]
const HOME_VAR: &str = "HOME";
#[cfg(not(windows))]
const DEFAULT_DATA_HOME: &str = ".local/share";

/// The page's script that copies the text it receives. The clipboard API is missing where the
/// page is not a secure context.
const COPY_SCRIPT: &str = include_str!("window.js");

/// Sends the text on the clipboard, or an empty one when the page may not read it.
const CLIPBOARD_SCRIPT: &str = include_str!("window_clipboard.js");

#[derive(Clone)]
pub struct Platform;

impl Platform {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self)
    }

    pub fn data_folder(&self) -> anyhow::Result<PathBuf> {
        data_folder(env::var_os(DATA_HOME_VAR), env::var_os(HOME_VAR))
            .ok_or_else(|| anyhow::anyhow!("set {DATA_HOME_VAR} or {HOME_VAR}"))
    }

    pub fn key_store(&self, folder: &Path) -> FileKeyStore {
        FileKeyStore::new(folder)
    }

    /// Whether the page takes the text.
    pub fn copy(&self, text: String) -> bool {
        match document::eval(COPY_SCRIPT).send(text) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("cannot copy: {error}");
                false
            }
        }
    }

    /// The text on the clipboard, when the page may read it.
    pub async fn clipboard_text(&self) -> Option<String> {
        match document::eval(CLIPBOARD_SCRIPT).recv::<String>().await {
            Ok(text) => Some(text).filter(|text| !text.is_empty()),
            Err(error) => {
                tracing::warn!("cannot read the clipboard: {error}");
                None
            }
        }
    }

    /// Opens `url` in the browser. Only a web address opens: another can start any program.
    pub fn open_url(&self, url: &str) -> anyhow::Result<()> {
        anyhow::ensure!(render::is_web_url(url), "only web addresses open");
        Ok(webbrowser::open(url)?)
    }
}

/// The app's folder in `data_home`, or in its default place under `home`. A relative path is no
/// answer, as the XDG rules say.
fn data_folder(data_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |path: OsString| Some(PathBuf::from(path)).filter(|path| path.is_absolute());
    let data_home = data_home
        .and_then(absolute)
        .or_else(|| Some(home.and_then(absolute)?.join(DEFAULT_DATA_HOME)))?;
    Some(data_home.join(APP_FOLDER))
}

/// Only Android ends a web view under its app.
pub fn reopens_page() -> bool {
    false
}

/// Only a phone asks for its PIN: the window never locks.
pub fn has_pin() -> bool {
    false
}

pub fn launch(startup: Startup) {
    let window = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(PHONE_SIZE)
        .with_min_inner_size(SMALLEST_SIZE);
    let config = dioxus::desktop::Config::new()
        .with_window(window)
        .with_menu(None)
        .with_background_color(BACKGROUND)
        .with_custom_head(app::page_head());
    let config = image_requests::serve(config, startup.images.clone());
    LaunchBuilder::desktop()
        .with_cfg(config)
        .with_context(startup)
        .launch(ui::App);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_web_address_opens() {
        let platform = Platform::new().unwrap();

        for url in [
            "file:///etc/hosts",
            "javascript:alert(1)",
            "intent://scan#Intent;end",
        ] {
            assert!(platform.open_url(url).is_err(), "{url}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn the_folder_is_in_the_data_home_else_under_home() {
        let home = || Some(OsString::from("/home/dev"));
        let in_data_home = data_folder(Some("/data".into()), home());
        let relative = data_folder(Some("data".into()), home());
        let unset = data_folder(None, home());

        let default = Some(PathBuf::from("/home/dev/.local/share/yetack-mobile"));
        assert_eq!(in_data_home, Some(PathBuf::from("/data/yetack-mobile")));
        assert_eq!(relative, default);
        assert_eq!(unset, default);
        assert_eq!(data_folder(None, None), None);
    }
}
