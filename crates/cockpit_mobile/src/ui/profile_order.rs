//! The page that changes the order of a machine's profiles, by a drag of their handles.

use cockpit_app::machine::MachineId;
use cockpit_app::state::{AppState, profiles};
use cockpit_protocol::ProfileId;
use dioxus::prelude::*;
use serde::Deserialize;

use super::icons::{HarnessLogo, Icon, IconKind};
use super::parts::{AppBar, Lead};
use super::pickers::MarkView;
use super::profiles::{profile_mark, use_machine};
use crate::phone::Phone;

/// Drags the rows of the list whose id it receives, and sends each move. The geometry comes first,
/// in a file of its own that `deno test` can load.
const DRAG_SCRIPT: &str = concat!(include_str!("row_places.js"), include_str!("row_drag.js"));

const LIST_ID: &str = "profile-order";

/// A row was dropped just above that of `before`, or below the last row of its program when it is
/// `None`.
#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Dropped {
    moved: ProfileId,
    before: Option<ProfileId>,
}

/// Whether the machine has two profiles of one program, whose order can change.
pub fn can_order(state: &AppState, machine: MachineId) -> bool {
    let ids = profiles::ordered_ids(state, machine);
    let groups = profiles::by_program(ids, |&id| profiles::product(state, machine, id));
    groups.iter().any(|(_, ids)| ids.len() > 1)
}

/// Moves the profiles as the page's script says, until the page closes.
async fn follow_drags(phone: Phone) {
    let mut drags = document::eval(DRAG_SCRIPT);
    if let Err(error) = drags.send(LIST_ID) {
        tracing::warn!("cannot drag the profiles: {error}");
    }
    while let Ok(Dropped { moved, before }) = drags.recv::<Dropped>().await {
        phone.update(|state, _| profiles::drop_profile(state, moved, before));
    }
}

#[component]
pub fn ProfileOrder() -> Element {
    let phone: Phone = use_context();
    let Some(machine) = use_machine(phone) else {
        return rsx! {};
    };
    let groups = {
        let state = phone.state.read();
        let ids = profiles::ordered_ids(&state, machine);
        profiles::by_program(ids, |&id| profiles::product(&state, machine, id))
    };
    rsx! {
        AppBar { title: "Order of the profiles", lead: Lead::Back }
        main { class: "page-scroll",
            div {
                id: LIST_ID,
                class: "profile-cards",
                onmounted: move |_| {
                    spawn(follow_drags(phone));
                },
                p { class: "form-hint list-hint",
                    "Drag a profile by its handle. The profile menus follow this order, on this phone only."
                }
                for (program , ids) in groups {
                    section { key: "{program.name()}",
                        h2 { class: "program",
                            HarnessLogo { program }
                            "{program.name()}"
                        }
                        for id in ids.iter().copied() {
                            OrderRow {
                                key: "{id.get()}",
                                machine,
                                profile: id,
                                movable: ids.len() > 1,
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn OrderRow(machine: MachineId, profile: ProfileId, movable: bool) -> Element {
    let phone: Phone = use_context();
    let shown = {
        let state = phone.state.read();
        profiles::profile(&state, machine, profile).map(|known| {
            (
                known.name.clone(),
                known.folder.display().to_string(),
                profile_mark(&state, machine, profile),
            )
        })
    };
    let Some((name, folder, mark)) = shown else {
        return rsx! {};
    };
    rsx! {
        article { class: "machine-card order-row", "data-row": "{profile.get()}",
            MarkView { mark }
            span { class: "choice-text",
                span { class: "choice-name",
                    "{name}"
                    if profile.is_default() {
                        span { class: "tag", "Default" }
                    }
                }
                span { class: "choice-sub mono ellipsis", "{folder}" }
            }
            if movable {
                span { class: "row-handle", aria_hidden: true,
                    Icon { kind: IconKind::Handle, size: 20 }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::HarnessKind;

    use super::*;

    #[test]
    fn the_order_can_change_with_two_profiles_of_one_program() {
        let atlas = MachineId::new(2);
        let (mut state, _) = crate::demo::agents();
        let mut can_order_two = |second: HarnessKind| {
            let profiles = &mut state.machines.get_mut(atlas).unwrap().profiles;
            profiles.truncate(2);
            profiles[0].harness = HarnessKind::ClaudeCode;
            profiles[1].harness = second;
            can_order(&state, atlas)
        };

        assert!(can_order_two(HarnessKind::ClaudeCode));
        assert!(!can_order_two(HarnessKind::Codex));
    }

    #[test]
    fn the_scripts_drops_are_read() {
        let above: Dropped = serde_json::from_str(r#"{"moved":3,"before":5}"#).unwrap();
        let last: Dropped = serde_json::from_str(r#"{"moved":3,"before":null}"#).unwrap();

        let moved = ProfileId::new(3);
        let before = Some(ProfileId::new(5));
        assert_eq!(above, Dropped { moved, before });
        assert_eq!(
            last,
            Dropped {
                moved,
                before: None
            }
        );
    }
}
