//! A tab dragged out of its window: onto another window of the app, or outside every window.
//!
//! The window the tab left keeps the pointer, so its script tells the relay as the pointer moves.
//! The relay finds the app's window under the pointer and tells that window's script where the
//! pointer is in its page: that window draws the lifted tab and the place it would land. On
//! release, that window says where the tab lands. Outside every window, the tab opens in a new
//! window at the pointer.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use cockpit_app::format;
use cockpit_app::state::actions::{self, TabDrop};
use cockpit_app::state::docks::{self, Dock, PopoutId, TabKey};
use cockpit_app::state::pages::{self, PageKey};
use cockpit_app::state::{AppState, WindowSpot};
use cockpit_protocol::AgentId;
use dioxus::desktop::DesktopContext;
use dioxus::desktop::tao::dpi::{LogicalPosition, PhysicalPosition, PhysicalSize};
use dioxus::prelude::document::Eval;
use serde::{Deserialize, Serialize};

use crate::connection::Cockpit;
use crate::ui::pages::PAGES_ROW;
use crate::ui::tab_drag::{self, Landing};

/// The name a group of app pages shows as it opens in a window.
const APP_PAGES: &str = "Pages";

/// Where the pointer sits, from the outer corner, in a window opened by a tab dropped outside
/// every window: past the title bar, on its row of tabs.
const NEW_WINDOW_GRAB: LogicalPosition<f64> = LogicalPosition::new(100.0, 56.0);

/// The tab lifted out of its window, as its page describes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Lifted {
    /// `None` for an app page's tab.
    agent: Option<AgentId>,
    /// The tab's key on the page.
    tab: String,
    pinned: bool,
    /// The lifted copy of the tab, which the window under the pointer draws.
    ghost: String,
    /// Where the pointer holds the tab, from its corner.
    grab_x: f64,
    grab_y: f64,
}

/// What a release outside the window the tab left does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Release {
    /// The tab opens in a window of its own.
    NewWindow,
    /// The window under the pointer takes it.
    OtherWindow,
    /// It stays: the pointer is over its own window's frame, or the tab cannot leave.
    Nothing,
}

/// What the relay tells a page's script.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ToPage<'lifted> {
    /// To the page the tab left: what a release does now, and the words that say it.
    Outside { release: Release, hint: String },
    /// To the page under the pointer: the tab hovers it.
    Hover(Hover<'lifted>),
    /// The tab left the page, or the drag ended.
    Leave,
    /// The tab was released at `x`, `y`: the page says where it lands.
    Drop { x: f64, y: f64 },
}

/// A tab from another window over a page, at `x`, `y` in the page's pixels.
#[derive(Debug, Serialize)]
struct Hover<'lifted> {
    x: f64,
    y: f64,
    /// As the rows of tabs name it: an agent's number, or the app pages' row.
    agent: String,
    tab: &'lifted str,
    pinned: bool,
    ghost: &'lifted str,
    grab_x: f64,
    grab_y: f64,
    /// The agent's title and status, for the chip of a group the tab would open.
    title: String,
    status: String,
    /// Whether the tab may land in the page's docks: the main window's are the shown agent's.
    docks: bool,
    /// Where the tab goes back to when it lands outside the page's docks.
    home: String,
}

/// A window's page that follows drags.
struct Page {
    script: Eval,
    window: DesktopContext,
}

/// The tab dragged out of the window `from`.
struct Away {
    from: Option<PopoutId>,
    lifted: Lifted,
    /// The window it hovers.
    over: Option<Option<PopoutId>>,
    /// What a release does, as the page the tab left last heard.
    release: Option<Release>,
}

/// Where the pointer is, for a tab dragged out of its window.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Under {
    /// Over another window of the app, at a point of its page.
    Window(Option<PopoutId>, LogicalPosition<f64>),
    /// Over no window of the app: a new window opens at the spot, when the system tells it.
    Screen(Option<WindowSpot>),
    /// Over the window the tab left, or anywhere for a tab that cannot leave it.
    Nothing,
}

impl Under {
    const fn release(self) -> Release {
        match self {
            Self::Window(..) => Release::OtherWindow,
            Self::Screen(_) => Release::NewWindow,
            Self::Nothing => Release::Nothing,
        }
    }
}

#[derive(Default)]
struct Relay {
    /// Each window's page, the main window's under `None`.
    pages: BTreeMap<Option<PopoutId>, Page>,
    away: Option<Away>,
}

/// Follows a tab dragged out of its window, across the app's windows. The main window holds it,
/// and its pop-outs share it.
#[derive(Clone, Default)]
pub struct TabDragRelay(Rc<RefCell<Relay>>);

impl TabDragRelay {
    /// The page of `window` follows drags with `script`.
    pub fn join(&self, window: Option<PopoutId>, script: Eval, context: DesktopContext) {
        self.0.borrow_mut().pages.insert(
            window,
            Page {
                script,
                window: context,
            },
        );
    }

    /// The page of `window` went. A tab dragged out of it lands nowhere: the window it hovers
    /// forgets it.
    pub fn part(&self, window: Option<PopoutId>) {
        let relay = &mut *self.0.borrow_mut();
        relay.pages.remove(&window);
        if let Some(Away {
            over: Some(left), ..
        }) = relay.away.take_if(|away| away.from == window)
        {
            send(&relay.pages, left, &ToPage::Leave);
        }
    }

    /// The tab `lifted` left the window `from`.
    pub fn lift(&self, cockpit: Cockpit, from: Option<PopoutId>, lifted: Lifted) {
        self.settle();
        self.0.borrow_mut().away = Some(Away {
            from,
            lifted,
            over: None,
            release: None,
        });
        self.follow(cockpit);
    }

    /// The pointer moved: the window under it draws the tab, and the window the tab left hears
    /// what a release would do.
    pub fn follow(&self, cockpit: Cockpit) {
        use dioxus::prelude::ReadableExt;

        let relay = &mut *self.0.borrow_mut();
        let Some(away) = relay.away.as_mut() else {
            return;
        };
        let under = under(&relay.pages, away.from, &away.lifted.tab);
        let over = match under {
            Under::Window(window, _) => Some(window),
            Under::Screen(_) | Under::Nothing => None,
        };
        if away.over != over
            && let Some(left) = away.over
        {
            send(&relay.pages, left, &ToPage::Leave);
        }
        away.over = over;
        if let Under::Window(window, point) = under {
            let hover = hover(&cockpit.state.peek(), &away.lifted, window, point);
            send(&relay.pages, window, &ToPage::Hover(hover));
        }
        let release = under.release();
        if away.release != Some(release) {
            away.release = Some(release);
            let hint = match release {
                Release::NewWindow => new_window_hint(&away.lifted.tab),
                Release::OtherWindow | Release::Nothing => String::new(),
            };
            send(&relay.pages, away.from, &ToPage::Outside { release, hint });
        }
    }

    /// The tab came back into its window, or the drag ended: the window it hovered forgets it.
    pub fn settle(&self) {
        let relay = &mut *self.0.borrow_mut();
        if let Some(Away {
            over: Some(left), ..
        }) = relay.away.take()
        {
            send(&relay.pages, left, &ToPage::Leave);
        }
    }

    /// The tab was released outside its window: the window under the pointer takes it, a new
    /// window opens for it, or it lands in its own window at `local`.
    pub fn release(&self, cockpit: Cockpit, local: Option<&Landing>) {
        let (away, under) = {
            let relay = &mut *self.0.borrow_mut();
            let Some(away) = relay.away.take() else {
                return;
            };
            let under = under(&relay.pages, away.from, &away.lifted.tab);
            if let Some(left) = away.over
                && !matches!(under, Under::Window(window, _) if window == left)
            {
                send(&relay.pages, left, &ToPage::Leave);
            }
            if let Under::Window(window, point) = under {
                send(
                    &relay.pages,
                    window,
                    &ToPage::Drop {
                        x: point.x,
                        y: point.y,
                    },
                );
            }
            (away, under)
        };
        match under {
            Under::Window(..) => {}
            Under::Screen(spot) => {
                let drop = TabDrop::NewWindow(spot);
                if let Some(page) = PageKey::from_page(&away.lifted.tab) {
                    cockpit.update(|state| pages::drop_page(state, page, drop, None));
                    return;
                }
                let (Some(TabKey::File(path)), Some(agent)) =
                    (TabKey::from_page(&away.lifted.tab), away.lifted.agent)
                else {
                    return;
                };
                cockpit.update(|state| actions::drop_file(state, agent, &path, drop));
            }
            Under::Nothing => {
                if let Some(local) = local {
                    tab_drag::drop_tab(cockpit, away.from, local);
                }
            }
        }
    }
}

fn send(pages: &BTreeMap<Option<PopoutId>, Page>, window: Option<PopoutId>, message: &ToPage<'_>) {
    if let Some(page) = pages.get(&window)
        && let Err(error) = page.script.send(message)
    {
        tracing::debug!("a window's drag script did not take a message: {error}");
    }
}

/// Whether the tab of the key `tab` may leave its window: a file's or a page's, not a terminal's.
pub fn leaves_its_window(tab: &str) -> bool {
    matches!(TabKey::from_page(tab), Some(TabKey::File(_))) || PageKey::from_page(tab).is_some()
}

/// Where the pointer is, for the tab `tab` dragged out of the window `from`. Only a file's or a
/// page's tab leaves its window.
fn under(pages: &BTreeMap<Option<PopoutId>, Page>, from: Option<PopoutId>, tab: &str) -> Under {
    let Some(page) = pages.get(&from).filter(|_| leaves_its_window(tab)) else {
        return Under::Nothing;
    };
    let cursor = match page.window.window.cursor_position() {
        Ok(cursor) if knows_screen_places(&page.window) => cursor,
        _ => return Under::Screen(None),
    };
    match window_at(pages, cursor) {
        Some(window) if window == from => Under::Nothing,
        Some(window) => pages
            .get(&window)
            .and_then(|target| page_point(&target.window, cursor))
            .map_or(Under::Nothing, |point| Under::Window(window, point)),
        None => Under::Screen(new_window_spot(&page.window, cursor)),
    }
}

/// Whether the system says where the pointer and the windows are on the screen. Wayland does not:
/// there tao puts the pointer and every window at 0, 0.
#[cfg(target_os = "linux")]
fn knows_screen_places(window: &DesktopContext) -> bool {
    use dioxus::desktop::tao::platform::unix::WindowExtUnix as _;
    use gtk::gdk::prelude::DisplayExtManual as _;
    use gtk::prelude::WidgetExt as _;

    !window.window.gtk_window().display().backend().is_wayland()
}

#[cfg(not(target_os = "linux"))]
const fn knows_screen_places(_window: &DesktopContext) -> bool {
    true
}

/// The app's window at the screen point `cursor`, if one is there and on top: its page's key.
#[cfg(windows)]
fn window_at(
    pages: &BTreeMap<Option<PopoutId>, Page>,
    cursor: PhysicalPosition<f64>,
) -> Option<Option<PopoutId>> {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};

    let point = POINT {
        x: screen_pixel(cursor.x),
        y: screen_pixel(cursor.y),
    };
    // SAFETY: WindowFromPoint takes the point by value. It returns null where no window is.
    let found = unsafe { WindowFromPoint(point) };
    if found.is_null() {
        return None;
    }
    // SAFETY: `found` came from WindowFromPoint. For a window that closed since, GetAncestor
    // returns null, which matches no page.
    let root = unsafe { GetAncestor(found, GA_ROOT) };
    pages
        .iter()
        .find(|(_, page)| page.window.window.hwnd() == root as isize)
        .map(|(&window, _)| window)
}

/// The app's window at the screen point `cursor`, its frame included: the system does not say
/// which window is on top, so the newest pop-out wins, as pop-outs usually sit over the main
/// window.
#[cfg(not(windows))]
fn window_at(
    pages: &BTreeMap<Option<PopoutId>, Page>,
    cursor: PhysicalPosition<f64>,
) -> Option<Option<PopoutId>> {
    pages
        .iter()
        .rev()
        .find(|(_, page)| {
            let window = &page.window.window;
            let Ok(corner) = window.outer_position() else {
                return false;
            };
            let size = window.outer_size();
            let (x, y) = (
                cursor.x - f64::from(corner.x),
                cursor.y - f64::from(corner.y),
            );
            window.is_visible()
                && !window.is_minimized()
                && (0.0..f64::from(size.width)).contains(&x)
                && (0.0..f64::from(size.height)).contains(&y)
        })
        .map(|(&window, _)| window)
}

/// The screen point `cursor` in the page of `window`, in the page's pixels.
fn page_point(
    window: &DesktopContext,
    cursor: PhysicalPosition<f64>,
) -> Option<LogicalPosition<f64>> {
    let corner = window.window.inner_position().ok()?;
    let scale = window.window.scale_factor();
    Some(LogicalPosition::new(
        (cursor.x - f64::from(corner.x)) / scale,
        (cursor.y - f64::from(corner.y)) / scale,
    ))
}

/// Where a window opened for a tab dropped at the screen point `cursor` goes: its row of tabs
/// under the pointer, and the whole window on the screen the pointer is on.
fn new_window_spot(window: &DesktopContext, cursor: PhysicalPosition<f64>) -> Option<WindowSpot> {
    let screen = window.window.monitor_from_point(cursor.x, cursor.y)?;
    let scale = screen.scale_factor();
    let size: PhysicalSize<f64> = crate::POPOUT_SIZE.to_physical(scale);
    let grab: PhysicalPosition<f64> = NEW_WINDOW_GRAB.to_physical(scale);
    let corner = screen.position();
    let room = screen.size();
    Some(WindowSpot {
        x: window_start(cursor.x - grab.x, corner.x, room.width, size.width),
        y: window_start(cursor.y - grab.y, corner.y, room.height, size.height),
    })
}

/// Where a window `extent` long opens along one side of a screen that starts at `start` and is
/// `length` long: at `wanted`, moved as far as it takes to hold the whole window. A window longer
/// than the screen starts with it.
fn window_start(wanted: f64, start: i32, length: u32, extent: f64) -> i32 {
    let start = f64::from(start);
    let end = start + f64::from(length) - extent;
    screen_pixel(wanted.min(end).max(start))
}

/// A screen coordinate, which fits an `i32` on any screen.
#[expect(
    clippy::cast_possible_truncation,
    reason = "screen coordinates are far within i32"
)]
fn screen_pixel(value: f64) -> i32 {
    value.round() as i32
}

/// What the page of `window` draws for the tab `lifted` at `point`.
fn hover<'lifted>(
    state: &AppState,
    lifted: &'lifted Lifted,
    window: Option<PopoutId>,
    point: LogicalPosition<f64>,
) -> Hover<'lifted> {
    let agent = lifted.agent;
    let (title, status) = agent
        .and_then(|agent| state.agents.get(&agent))
        .map_or_else(
            || (APP_PAGES.to_owned(), String::new()),
            |entry| {
                (
                    entry.summary.title.clone(),
                    format::agent_status_class(&entry.summary),
                )
            },
        );
    let home = match (TabKey::from_page(&lifted.tab), agent) {
        (Some(tab), Some(agent)) => home_hint(state, agent, &tab, &title),
        _ => page_home_hint(state, agent, &title),
    };
    Hover {
        x: point.x,
        y: point.y,
        agent: agent.map_or_else(|| PAGES_ROW.to_owned(), |agent| agent.get().to_string()),
        tab: &lifted.tab,
        pinned: lifted.pinned,
        ghost: &lifted.ghost,
        grab_x: lifted.grab_x,
        grab_y: lifted.grab_y,
        title,
        status,
        docks: window.is_some() || agent.is_none_or(|agent| state.ui.selected == Some(agent)),
        home,
    }
}

/// Says where `agent`'s tab goes back to in the main window, which then shows the agent.
fn home_hint(state: &AppState, agent: AgentId, tab: &TabKey, title: &str) -> String {
    let back = match docks::tab_dock(state, agent, tab) {
        Dock::Window(id) => state
            .ui
            .popouts
            .get(&id)
            .map_or(Dock::Side, |popout| popout.back_of(agent, tab)),
        dock => dock,
    };
    let dock = match back {
        Dock::Bottom => "bottom",
        Dock::Side | Dock::Window(_) => "side",
    };
    if state.ui.selected == Some(agent) {
        format!("Back to {title}'s {dock} dock")
    } else {
        format!("Shows {title}, with this tab back in its {dock} dock")
    }
}

/// Says where a page's tab goes back to in the main window: an agent page to its agent's dock,
/// which then shows, an app page to the side dock.
fn page_home_hint(state: &AppState, agent: Option<AgentId>, title: &str) -> String {
    match agent {
        None => "Back to the side dock".to_owned(),
        Some(agent) if state.ui.selected == Some(agent) => format!("Back to {title}'s dock"),
        Some(_) => format!("Shows {title}, with this page back in its dock"),
    }
}

/// Says that a release opens the tab `tab` in a window of its own.
fn new_window_hint(tab: &str) -> String {
    let name = match (TabKey::from_page(tab), PageKey::from_page(tab)) {
        (Some(TabKey::File(path)), _) => file_name(&path),
        (_, Some(page)) => page.name().to_owned(),
        (Some(TabKey::Terminal(_)) | None, None) => String::new(),
    };
    format!("Release outside the window: {name} opens in a window of its own")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cockpit_protocol::AgentStatus;
    use serde_json::json;

    use super::*;
    use cockpit_app::state::{state_with, summary};

    /// The script reads these fields and words by name: a rename in Rust would make it read
    /// `undefined`, with no error.
    #[test]
    fn the_messages_to_a_page_are_pinned() {
        let outside = ToPage::Outside {
            release: Release::NewWindow,
            hint: "h".to_owned(),
        };
        let hover = ToPage::Hover(Hover {
            x: 1.0,
            y: 2.0,
            agent: "3".to_owned(),
            tab: "file:a.rs",
            pinned: false,
            ghost: "<div></div>",
            grab_x: 4.0,
            grab_y: 5.0,
            title: "t".to_owned(),
            status: "s".to_owned(),
            docks: true,
            home: "b".to_owned(),
        });

        assert_eq!(
            serde_json::to_value(&outside).unwrap(),
            json!({ "kind": "outside", "release": "new_window", "hint": "h" })
        );
        assert_eq!(
            serde_json::to_value(Release::OtherWindow).unwrap(),
            json!("other_window")
        );
        assert_eq!(
            serde_json::to_value(Release::Nothing).unwrap(),
            json!("nothing")
        );
        assert_eq!(
            serde_json::to_value(&hover).unwrap(),
            json!({
                "kind": "hover", "x": 1.0, "y": 2.0, "agent": "3", "tab": "file:a.rs",
                "pinned": false, "ghost": "<div></div>", "grab_x": 4.0, "grab_y": 5.0,
                "title": "t", "status": "s", "docks": true, "home": "b",
            })
        );
        assert_eq!(
            serde_json::to_value(ToPage::Leave).unwrap(),
            json!({ "kind": "leave" })
        );
        assert_eq!(
            serde_json::to_value(ToPage::Drop { x: 1.0, y: 2.0 }).unwrap(),
            json!({ "kind": "drop", "x": 1.0, "y": 2.0 })
        );
    }

    /// A file's and a page's tab leave their window. A terminal's stays, since its output goes to
    /// the main window's page alone.
    #[test]
    fn files_and_pages_leave_their_window_and_terminals_stay() {
        assert!(leaves_its_window("file:src/lib.rs"));
        assert!(leaves_its_window(&PageKey::Settings.to_page()));
        assert!(leaves_its_window(
            &PageKey::AgentMap(AgentId::new(2)).to_page()
        ));
        assert!(!leaves_its_window("terminal:4"));
        let app_page: Lifted = serde_json::from_value(json!({
            "agent": null, "tab": "page:settings", "pinned": false, "ghost": "<div></div>",
            "grab_x": 0.0, "grab_y": 0.0,
        }))
        .unwrap();
        assert_eq!(app_page.agent, None);
    }

    /// A window that goes sends no release: the window the tab hovers would go on drawing it, and
    /// start no drag of its own.
    #[test]
    fn a_drag_out_of_a_window_ends_when_the_window_goes() {
        let relay = TabDragRelay::default();
        let lifted: Lifted = serde_json::from_value(json!({
            "agent": 1, "tab": "file:a.rs", "pinned": false, "ghost": "<div></div>",
            "grab_x": 0.0, "grab_y": 0.0,
        }))
        .unwrap();
        let from = Some(PopoutId::new(1));
        relay.0.borrow_mut().away = Some(Away {
            from,
            lifted,
            over: Some(None),
            release: None,
        });

        relay.part(Some(PopoutId::new(2)));
        let kept = relay.0.borrow().away.is_some();
        relay.part(from);

        assert!(kept, "another window going leaves the drag alone");
        assert!(relay.0.borrow().away.is_none());
    }

    #[test]
    fn a_new_window_stays_on_the_screen_under_the_pointer() {
        // A screen 1920 pixels wide, and one at its left, for a window 1350 pixels wide.
        assert_eq!(
            window_start(350.0, 0, 1920, 1350.0),
            350,
            "where it is wanted"
        );
        assert_eq!(
            window_start(1750.0, 0, 1920, 1350.0),
            570,
            "at the right edge"
        );
        assert_eq!(window_start(-60.0, 0, 1920, 1350.0), 0, "at the left edge");
        assert_eq!(
            window_start(-2000.0, -1920, 1920, 1350.0),
            -1920,
            "on the screen at the left"
        );
        assert_eq!(
            window_start(100.0, 0, 1280, 1350.0),
            0,
            "longer than the screen"
        );
    }

    #[test]
    fn the_hints_name_the_file_and_the_dock_the_tab_goes_back_to() {
        let agent = AgentId::new(1);
        let mut state = state_with(vec![summary(1, AgentStatus::Idle)]);
        for name in ["a.rs", "b.rs"] {
            actions::open_file(&mut state, agent, PathBuf::from(name), None);
        }
        actions::move_file(&mut state, agent, Path::new("b.rs"), Dock::Bottom, None);
        actions::pop_out_file(&mut state, agent, Path::new("b.rs"));
        let title = state.agents[&agent].summary.title.clone();
        let elsewhere = home_hint(&state, agent, &TabKey::File(PathBuf::from("b.rs")), &title);
        state.ui.selected = Some(agent);

        assert_eq!(
            elsewhere,
            format!("Shows {title}, with this tab back in its bottom dock")
        );
        assert_eq!(
            new_window_hint("file:src/lexer.rs"),
            "Release outside the window: lexer.rs opens in a window of its own"
        );
        assert_eq!(
            home_hint(&state, agent, &TabKey::File(PathBuf::from("b.rs")), &title),
            format!("Back to {title}'s bottom dock")
        );
        assert_eq!(
            home_hint(&state, agent, &TabKey::File(PathBuf::from("a.rs")), &title),
            format!("Back to {title}'s side dock")
        );
    }
}
