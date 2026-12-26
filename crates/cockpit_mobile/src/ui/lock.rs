//! The page that covers the locked app, and the script that reaches Android's side of the lock.

use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::parts::{Button, ButtonKind};
use super::presence::use_presence;
use crate::app_lock::{AppLock, Effect, FromLock, ToLock};
use crate::phone::Phone;

/// Takes `ToLock` and sends `FromLock`.
const SCRIPT: &str = include_str!("lock.js");

/// The same, on a made-up question.
const DEMO_SCRIPT: &str = concat!(include_str!("lock_demo.js"), include_str!("lock.js"));

/// Whose fingerprint unlocks the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finger {
    Users,
    /// The demo's, which passes once the user presses Unlock.
    MadeUp,
}

impl Phone {
    /// Changes the lock, then carries out the effects.
    pub fn step_lock(&self, step: impl FnOnce(&mut AppLock) -> Vec<Effect>) {
        let mut lock = self.lock;
        let effects = step(&mut lock.write());
        for effect in effects {
            match effect {
                Effect::Tell(command) => self.tell_lock(&command),
                Effect::Save => self.save_lock(self.lock.peek().settings()),
            }
        }
    }

    pub fn tell_lock(&self, command: &ToLock) {
        if let Some(script) = *self.lock_script.peek()
            && let Err(error) = script.send(command)
        {
            tracing::warn!("cannot reach the app's lock: {error}");
        }
    }
}

/// Follows Android's side of the lock while the app runs.
pub fn use_lock(phone: Phone, finger: Finger) {
    use_future(move || async move {
        let mut script = document::eval(match finger {
            Finger::Users => SCRIPT,
            Finger::MadeUp => DEMO_SCRIPT,
        });
        let mut shared = phone.lock_script;
        shared.set(Some(script));
        if finger == Finger::Users {
            phone.step_lock(AppLock::unlock);
        }
        loop {
            match script.recv::<FromLock>().await {
                Ok(event) => phone.step_lock(|lock| lock.hear(&event)),
                Err(document::EvalError::Serialization(error)) => {
                    tracing::warn!("cannot read what the app's lock says: {error}");
                }
                Err(_) => return,
            }
        }
    });
    let guards = use_memo(move || phone.lock.read().is_on());
    use_effect(move || {
        let on = guards();
        if phone.lock_script.read().is_some() {
            phone.tell_lock(&ToLock::Guard { on });
        }
    });
    // An effect runs once the page has what the return changed.
    let last_return = use_memo(move || phone.lock.read().last_return());
    use_effect(move || {
        if let Some(number) = last_return() {
            phone.tell_lock(&ToLock::Uncover { number });
        }
    });
}

/// Covers every other page at once, and fades away when the app unlocks.
#[component]
pub fn LockPage() -> Element {
    let phone: Phone = use_context();
    let locked = use_memo(move || phone.lock.read().is_locked());
    let Some(shown) = use_presence(locked().then_some(())) else {
        return rsx! {};
    };
    rsx! {
        main {
            class: if shown.leaving { "lock-page leaving" } else { "lock-page" },
            inert: shown.leaving.then_some(true),
            span { class: "empty-icon", Icon { kind: IconKind::Lock, size: 26 } }
            h1 { "Yetack is locked" }
            Button {
                kind: ButtonKind::Primary,
                onclick: move |()| phone.step_lock(AppLock::unlock),
                "Unlock"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use dioxus::dioxus_core::{AttributeValue, Mutation};

    use super::*;
    use crate::demo;
    use crate::dictation::Dictation;
    use crate::page_images::PageImages;
    use crate::platform::Platform;
    use crate::startup::{Run, Startup};
    use crate::ui::App;

    /// Whether the app on the agents list draws the lock's page, and whether anything is inert.
    fn drawn(is_locked: bool) -> (bool, bool) {
        let (state, phone) = demo::agents();
        let mut dom = VirtualDom::new(App).with_root_context(Startup {
            platform: Platform::new().unwrap(),
            state,
            phone,
            run: Run::Still,
            dictation: Dictation::default(),
            lock: AppLock::made_up(is_locked),
            images: PageImages::default(),
        });
        let edits = dom.rebuild_to_vec().edits;
        let sets = |searched: &str, wanted: &AttributeValue| {
            edits.iter().any(|edit| {
                matches!(edit, Mutation::SetAttribute { name, value, .. }
                    if *name == searched && value == wanted)
            })
        };
        let page = AttributeValue::Text("lock-page".to_owned());
        (
            sets("class", &page),
            sets("inert", &AttributeValue::Bool(true)),
        )
    }

    #[test]
    fn a_locked_app_shows_the_lock_alone_and_its_pages_take_no_input() {
        assert_eq!(drawn(/* is_locked */ true), (true, true));
        assert_eq!(drawn(/* is_locked */ false), (false, false));
    }
}
