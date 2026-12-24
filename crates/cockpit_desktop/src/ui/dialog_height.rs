//! A dialog's height follows its content with an animation: a list that gets shorter, a tab
//! switch or a note that shows. CSS cannot animate a height that follows the content, so a page
//! script watches each dialog's parts and animates the dialog from its last height to its new one.
//! [`follow_content`] does the same for one element that is no dialog.

use dioxus::prelude::*;
use serde::Serialize;

use crate::ui::dialogs::OVERLAY_CLASS;
use crate::ui::presence::LEAVING;

/// Waits for its settings, then watches every dialog. Field names are serde's names for
/// `Settings`.
const SCRIPT: &str = include_str!("dialog_height.js");

/// The names the scripts read: the motion tokens of the interface rules, a growth's and a
/// shrink's, and, for the dialogs' script, the classes it finds dialogs by.
#[derive(Serialize)]
struct Settings {
    dialog_class: &'static str,
    overlay_class: &'static str,
    grow_duration: &'static str,
    grow_easing: &'static str,
    shrink_duration: &'static str,
    shrink_easing: &'static str,
}

const SETTINGS: Settings = Settings {
    dialog_class: "dialog",
    overlay_class: OVERLAY_CLASS,
    grow_duration: "--motion-in",
    grow_easing: "--ease-out",
    shrink_duration: "--motion-out",
    shrink_easing: "--ease-in",
};

/// What [`follow_content`]'s element sends, bubbling, once its height changed or started to: a
/// script that places it by its height places it again, in the same frame.
pub const HEIGHT_EVENT: &str = "cockpit-height";

/// Animates one element's height as its content grows or shrinks, such as text that wraps onto
/// more lines. Given the element's id, it watches the element's first child, its content, and
/// animates the element from its last height to the new one. The element clips its content. An
/// element in a `leaving` one plays that exit alone. It reads the motion tokens of `Settings`.
const FOLLOW_SCRIPT: &str = include_str!("dialog_height_follow.js");

/// Animates the height of the element `id` names, which is on the page, as its content changes.
/// Run it when the element mounts.
pub fn follow_content(id: &str) {
    let script = document::eval(FOLLOW_SCRIPT);
    let sent = script
        .send(id)
        .and_then(|()| script.send(HEIGHT_EVENT))
        .and_then(|()| script.send(LEAVING))
        .and_then(|()| script.send(SETTINGS));
    if let Err(error) = sent {
        tracing::warn!("cannot animate the height of {id}: {error}");
    }
}

/// Starts the script once, for every dialog the window shows from then on.
pub fn start() {
    let script = document::eval(SCRIPT);
    if let Err(error) = script.send(SETTINGS) {
        tracing::warn!("cannot start the script that animates the dialogs' height: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_reads_each_setting_by_its_serde_name() {
        let value = serde_json::to_value(SETTINGS).unwrap();
        let names: Vec<&String> = value.as_object().unwrap().keys().collect();

        assert_eq!(names.len(), 6);
        for name in names {
            assert!(
                SCRIPT.contains(&format!("settings.{name}")),
                "the script does not read {name}"
            );
        }
    }

    /// A name the script reads that the app does not send is `undefined` there, with no error.
    #[test]
    fn the_follow_script_reads_the_motion_settings_the_app_sends() {
        let value = serde_json::to_value(SETTINGS).unwrap();
        let sent = value.as_object().unwrap();
        let read: Vec<&str> = FOLLOW_SCRIPT
            .split("settings.")
            .skip(1)
            .filter_map(|rest| {
                rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
            })
            .collect();

        assert_eq!(
            read,
            [
                "grow_duration",
                "shrink_duration",
                "grow_easing",
                "shrink_easing"
            ]
        );
        for name in read {
            assert!(sent.contains_key(name), "the app does not send {name}");
        }
    }
}
