//! The banner of another agent that needs the user, over every screen. A tap opens the agent's
//! chat. A swipe up puts the banner away, and so does its time.

use std::time::Duration;

use dioxus::dioxus_core::Task;
use dioxus::prelude::*;

use super::presence::use_presence;
use crate::banner::Banner;
use crate::phone::Phone;

/// How long a banner stays while the app is in front.
const LIFE: Duration = Duration::from_secs(6);
/// How far up a swipe puts the banner away, in CSS pixels.
const SWIPE: f64 = 24.0;
/// How far a finger moves during a tap, in CSS pixels.
const TAP_SLOP: f64 = 6.0;

/// A finger on the banner, or what it did there last.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    /// The banner's number.
    banner: u32,
    /// Where the finger came down.
    from: f64,
    /// Zero or less: the banner only moves up.
    by: f64,
    finger: Finger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finger {
    Down,
    /// It left without a move: the click that follows is a tap.
    Tapped,
    /// It moved, and the click that follows is none.
    Moved,
}

impl Drag {
    fn new(banner: u32, from: f64) -> Self {
        Self {
            banner,
            from,
            by: 0.0,
            finger: Finger::Down,
        }
    }

    fn to(self, y: f64) -> Self {
        Self {
            by: (y - self.from).min(0.0),
            ..self
        }
    }

    /// The finger leaves. A banner swiped away goes from where the finger left it, and another
    /// one falls back in its place.
    fn released(self) -> Self {
        let finger = if self.by < -TAP_SLOP {
            Finger::Moved
        } else {
            Finger::Tapped
        };
        let by = if self.is_away() { self.by } else { 0.0 };
        Self { by, finger, ..self }
    }

    fn is_away(self) -> bool {
        self.by <= -SWIPE
    }
}

/// A banner with what its agent is called now.
#[derive(Debug, Clone, PartialEq)]
struct Named {
    banner: Banner,
    title: String,
}

#[component]
pub fn AgentBanner() -> Element {
    let phone: Phone = use_context();
    let named = use_memo(move || {
        let (state, own) = (phone.state.read(), phone.phone.read());
        let banner = own.shown_banner(&state)?.clone();
        let title = state.agents.get(&banner.agent)?.summary.title.clone();
        Some(Named { banner, title })
    });
    use_life(phone, named);
    let mut drag = use_signal(|| None::<Drag>);
    let Some(shown) = use_presence(named()) else {
        return rsx! {};
    };
    let Named { banner, title } = shown.value;
    let Banner {
        agent,
        text,
        number,
    } = banner;
    let dragged = drag().filter(|drag| drag.banner == number);
    let down = move || drag().filter(|drag| drag.finger == Finger::Down);
    let by = dragged.map_or(0.0, |drag| drag.by);
    let held = if down().is_some() { " held" } else { "" };
    let leaving = if shown.leaving { " leaving" } else { "" };
    let release = move |_: PointerEvent| {
        if let Some(let_go) = down() {
            drag.set(Some(let_go.released()));
            if let_go.is_away() {
                phone.change_phone(|own| own.close_banner(let_go.banner));
            }
        }
    };
    rsx! {
        div {
            class: "agent-banner status-needs-you{held}{leaving}",
            role: "status",
            inert: shown.leaving.then_some(true),
            style: "transform: translateY({by}px)",
            onpointerdown: move |event: PointerEvent| {
                drag.set(Some(Drag::new(number, event.client_coordinates().y)));
            },
            onpointermove: move |event: PointerEvent| {
                if let Some(held) = down() {
                    drag.set(Some(held.to(event.client_coordinates().y)));
                }
            },
            onpointerup: release,
            onpointerleave: release,
            onpointercancel: release,
            button {
                class: "banner-open",
                r#type: "button",
                onclick: move |_| {
                    let last = drag();
                    match last.filter(|drag| drag.finger == Finger::Moved) {
                        // A key's click may come next.
                        Some(moved) => drag.set(Some(Drag { finger: Finger::Tapped, ..moved })),
                        None => phone.open_from_banner(agent),
                    }
                },
                span { class: "status-dot", aria_hidden: true }
                span { class: "banner-text",
                    span { class: "banner-title", "{title}" }
                    span { class: "banner-wait", "{text}" }
                }
                span { class: "button", "Open" }
            }
        }
    }
}

/// Closes the banner once its time is over, or once it no longer shows. Its time counts while the
/// user sees the app: one that comes behind other apps, or under the lock, waits.
fn use_life(phone: Phone, named: Memo<Option<Named>>) {
    let mut counting = use_hook(|| CopyValue::new(None::<Task>));
    let shown = use_memo(move || named.read().as_ref().map(|named| named.banner.number));
    let seen = use_memo(move || phone.is_seen());
    use_effect(move || {
        let (shown, seen) = (shown(), seen());
        if let Some(task) = counting.take() {
            task.cancel();
        }
        let Some(number) = shown else {
            let over = phone
                .phone
                .peek()
                .banner
                .as_ref()
                .map(|banner| banner.number);
            if let Some(over) = over {
                phone.change_phone(|own| own.close_banner(over));
            }
            return;
        };
        if seen {
            counting.set(Some(spawn(async move {
                tokio::time::sleep(LIFE).await;
                phone.change_phone(|own| own.close_banner(number));
            })));
        }
    });
}

#[cfg(test)]
mod tests {
    use cockpit_app::state::{Alert, AlertKind};
    use cockpit_protocol::AgentStatus;

    use super::*;
    use crate::app_lock::AppLock;
    use crate::demo;
    use crate::phone::testing;
    use crate::phone_state::{PhoneState, Screen};

    const MOMENT: Duration = Duration::from_millis(100);

    fn page() -> Element {
        rsx! {
            AgentBanner {}
        }
    }

    /// The demo on an agent's page, before any banner.
    fn opened() -> (VirtualDom, Phone) {
        let (state, own, _) = demo::opened();
        let mut dom = testing::dom(state, own, page);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        (dom, phone)
    }

    fn raise(phone: Phone) {
        let alert = Alert {
            agent: demo::waiting_agent(),
            kind: AlertKind::NeedsYou,
            title: String::new(),
            body: "Waits for approval: git push".to_owned(),
        };
        phone.update(|state, own| own.raise_banner(state, vec![alert]));
    }

    fn is_up(phone: Phone) -> bool {
        phone.phone.peek().banner.is_some()
    }

    #[tokio::test(start_paused = true)]
    async fn a_banner_goes_once_its_time_is_over() {
        let (mut dom, phone) = opened();
        dom.in_scope(ScopeId::APP, || raise(phone));

        testing::run_for(&mut dom, LIFE.checked_sub(MOMENT).unwrap()).await;
        let early = is_up(phone);
        testing::run_for(&mut dom, MOMENT * 2).await;

        assert!(early);
        assert!(!is_up(phone));
    }

    #[tokio::test(start_paused = true)]
    async fn a_banner_that_comes_while_the_app_is_behind_waits_for_the_user() {
        let (mut dom, phone) = opened();
        dom.in_scope(ScopeId::APP, || {
            phone.behind();
            raise(phone);
        });

        testing::run_for(&mut dom, LIFE * 10).await;
        let behind = is_up(phone);
        dom.in_scope(ScopeId::APP, || phone.in_front());
        testing::run_for(&mut dom, LIFE + MOMENT).await;

        assert!(behind);
        assert!(!is_up(phone));
    }

    #[tokio::test(start_paused = true)]
    async fn a_banner_that_comes_under_the_lock_waits_for_the_user() {
        let (mut dom, phone) = opened();
        let set_locked = |dom: &VirtualDom, locked| {
            dom.in_scope(ScopeId::APP, || {
                let mut lock = phone.lock;
                lock.set(AppLock::made_up(locked));
            });
        };
        set_locked(&dom, true);
        dom.in_scope(ScopeId::APP, || raise(phone));

        testing::run_for(&mut dom, LIFE * 10).await;
        let locked = is_up(phone);
        set_locked(&dom, false);
        testing::run_for(&mut dom, LIFE + MOMENT).await;

        assert!(locked);
        assert!(!is_up(phone));
    }

    #[tokio::test(start_paused = true)]
    async fn a_banner_whose_agent_got_its_answer_does_not_come_back() {
        let (mut dom, phone) = opened();
        let waiting = demo::waiting_agent();
        let set = |dom: &VirtualDom, status| {
            dom.in_scope(ScopeId::APP, || {
                phone.update(|state, _| {
                    state.agents.get_mut(&waiting).unwrap().summary.status = status;
                });
            });
        };
        dom.in_scope(ScopeId::APP, || raise(phone));
        testing::run_for(&mut dom, MOMENT).await;

        set(&dom, AgentStatus::Working);
        testing::run_for(&mut dom, MOMENT).await;
        set(&dom, AgentStatus::NeedsYou);
        testing::run_for(&mut dom, MOMENT).await;

        assert!(!is_up(phone));
    }

    #[tokio::test]
    async fn opening_it_leaves_every_screen_and_keeps_the_new_agents_message() {
        let (state, own) = demo::agents();
        let mut dom = testing::dom(state, own, page);
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        let waiting = demo::waiting_agent();

        dom.in_scope(ScopeId::APP, || {
            phone.update_form(PhoneState::open_new_agent);
            let mut drafts = phone.drafts;
            drafts.write().new_agent.prompt.text = "Fix the tides".to_owned();
            phone.open(Screen::NewAgentFolder);
            phone.open_from_banner(waiting);
        });

        assert_eq!(phone.phone.peek().screens, [Screen::Agent(waiting)]);
        assert_eq!(phone.state.peek().ui.selected, Some(waiting));
        assert!(phone.state.peek().ui.pages.new_agent().is_some());
        assert_eq!(phone.drafts.peek().new_agent.prompt.text, "Fix the tides");
    }

    #[test]
    fn a_finger_taps_drags_or_swipes_the_banner_away() {
        let released = |to: f64| {
            let drag = Drag::new(1, 40.0).to(to);
            (drag.is_away(), drag.released().finger, drag.released().by)
        };

        assert_eq!(released(38.0), (false, Finger::Tapped, 0.0));
        assert_eq!(
            released(90.0),
            (false, Finger::Tapped, 0.0),
            "it does not go down"
        );
        assert_eq!(released(28.0), (false, Finger::Moved, 0.0));
        assert_eq!(released(10.0), (true, Finger::Moved, -30.0));
    }
}
