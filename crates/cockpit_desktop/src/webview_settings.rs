//! The WebKitGTK settings the app changes.
//!
//! - Accelerated compositing is off. With it on, WebKitGTK 2.54 draws an animation's first frame
//!   once more after its last, at random: a popover, a dialog or a card flashes as it opens or
//!   closes. Without it, the page draws on the main thread, and the window's animations, short
//!   and small, still run at the screen's rate.
//!
//!   It goes through the environment, which WebKitGTK reads as it creates the web view. The web
//!   view's hardware acceleration setting, changed once the view exists, stops the view's drawing
//!   at its first resize to full screen: the window stays blank until the app restarts.
//! - Smooth scrolling is off. It spreads a wheel notch over several frames, so the chat's scroll
//!   script sees the first frames of a notch still at the bottom, and a notch feels slow.
//! - GTK gets a DPI of 96 when it has none. GTK 3 on Wayland reads the DPI from the
//!   `org.gnome.desktop.interface` settings schema, and without the schema, as in a `nix develop`
//!   shell, it reports -1. WebKitGTK 2.54 zooms the page by that DPI over 96, so the page lays
//!   out at a negative size and the window stays blank.

use std::ffi::OsStr;

use dioxus::desktop::wry::WebViewExtUnix as _;
use gtk::gdk::Screen;
use gtk::glib::BoolError;
use webkit2gtk::{SettingsExt as _, WebViewExt as _};

/// The variable that turns accelerated compositing off before the web view exists.
const COMPOSITING_VAR: &str = "WEBKIT_DISABLE_COMPOSITING_MODE";

/// The DPI that WebKitGTK draws a page at 100%.
const DEFAULT_DPI: f64 = 96.0;

/// Sets the variable, unless the user set it: their value wins.
///
/// Safe code cannot do it: WebKitGTK reads the variable from the process's environment, and a
/// restart of the app with the variable set would be the only other way.
///
/// # Safety
///
/// No other thread may run: it would read or write the environment while this writes it.
pub unsafe fn turn_off_accelerated_compositing() {
    if !needs_setting(std::env::var_os(COMPOSITING_VAR).as_deref()) {
        return;
    }
    // SAFETY: the caller guarantees that no other thread runs.
    unsafe { std::env::set_var(COMPOSITING_VAR, "1") };
}

/// Turns off smooth scrolling in the window's web view, which must exist.
pub fn turn_off_smooth_scrolling() {
    let window = dioxus::desktop::window();
    match window.webview.webview().settings() {
        Some(settings) => settings.set_enable_smooth_scrolling(false),
        None => tracing::warn!("cannot turn off smooth scrolling: the web view has no settings"),
    }
}

/// Gives GTK a DPI when it has none. It must run before the first web view, which reads the DPI
/// as it starts.
///
/// It starts GTK, so it runs on the thread that later runs the window's event loop.
pub fn set_missing_dpi() -> Result<(), BoolError> {
    gtk::init()?;
    let Some(screen) = Screen::default() else {
        return Ok(());
    };
    if let Some(dpi) = missing_dpi(screen.resolution()) {
        screen.set_resolution(dpi);
    }
    Ok(())
}

/// Whether the app sets the variable, given its value at the start.
fn needs_setting(current: Option<&OsStr>) -> bool {
    current.is_none()
}

/// The DPI to give GTK, given the resolution it reports: -1 when nothing set one.
fn missing_dpi(resolution: f64) -> Option<f64> {
    if resolution > 0.0 {
        None
    } else {
        Some(DEFAULT_DPI)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_is_set_only_when_the_user_did_not_set_it() {
        assert!(needs_setting(None));
        assert!(!needs_setting(Some(OsStr::new("0"))));
        assert!(!needs_setting(Some(OsStr::new("1"))));
        assert!(!needs_setting(Some(OsStr::new(""))));
    }

    #[test]
    fn a_missing_dpi_becomes_96_and_a_set_one_stays() {
        assert_eq!(missing_dpi(-1.0), Some(96.0));
        assert_eq!(missing_dpi(f64::NAN), Some(96.0));
        assert_eq!(missing_dpi(96.0), None);
        assert_eq!(missing_dpi(144.0), None);
    }
}
