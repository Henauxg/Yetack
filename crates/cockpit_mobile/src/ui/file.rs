//! A file of an agent: its diff, its text, its rendered Markdown, or its image.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cockpit_app::render::{self, DiffRow, LineKind};
use cockpit_app::state::docks::Dock;
use cockpit_app::state::file_content::ReadState;
use cockpit_app::state::file_lookup::{self, CUT_SHORT_NOTE, Card, Mark, Next};
use cockpit_app::state::file_quotes::{self, FileMark};
use cockpit_app::state::{FileRead, Loadable, NotFound, ViewMode, actions, file_reread};
use cockpit_protocol::{AgentId, FoundFile, IgnoredSearch};
use dioxus::prelude::*;

use super::file_quotes::{FileQuoteLayer, LinePins, PickFoot};
use super::growing::use_growing;
use super::icons::{Icon, IconKind};
use super::images::{Thumbnail, ThumbnailSize};
use super::markdown::LongMarkdown;
use super::parts::{
    AgentGone, AppBar, Button, ButtonKind, Empty, Lead, LineCountsView, TapButton, use_copy,
};
use super::quotes::QuoteField;
use super::tabs::TabsButton;
use crate::file_pick::FilePick;
use crate::file_view::{
    self, Body, Choice, Content, FileHead, FileKind, FileWatch, Group, LineLooks, Lines, Source,
};
use crate::phone::{Clock, Phone};
use crate::quotes_view;

/// Scrolls the file to its marked line.
const MARK_SCRIPT: &str = include_str!("file_mark.js");

/// How many blocks of lines draw at once on each side of the first one, and how many each pause
/// adds there.
const FIRST_BLOCKS: usize = 2;
const MORE_BLOCKS: usize = 1;

/// The edits that show on their own drawn at once, and those each pause adds.
const FIRST_GROUPS: usize = 6;
const MORE_GROUPS: usize = 6;

/// The placeholder lines shown while the file loads, in percent of the text's width.
const LOADING_LINE_WIDTHS: [u8; 8] = [46, 72, 64, 30, 81, 58, 69, 38];

/// A text made, with what it is of.
#[derive(Debug, Clone, PartialEq)]
struct Made {
    path: PathBuf,
    mode: ViewMode,
    body: Arc<Body>,
}

/// Makes the shown file's text with `make`, apart from the screen, again at each change of what it is
/// made from.
fn use_body(
    agent: AgentId,
    make: impl Fn(&Source) -> Body + Clone + Send + 'static,
) -> Signal<Option<Made>> {
    let phone: Phone = use_context();
    let mut watch = use_hook(|| CopyValue::new(FileWatch::default()));
    let version = use_memo(move || watch.write().follow(&phone.state.read(), agent));
    let mut made = use_signal(|| None::<Made>);
    use_effect(move || {
        let version = version();
        let Some(source) = watch.peek().source() else {
            return;
        };
        let make = make.clone();
        spawn(async move {
            let (path, mode) = (source.path.clone(), source.mode);
            let making = tokio::task::spawn_blocking(move || make(&source));
            match making.await {
                // A later change makes its own.
                Ok(body) if watch.peek().version() == version => made.set(Some(Made {
                    path,
                    mode,
                    body: Arc::new(body),
                })),
                Ok(_) => {}
                Err(error) => tracing::error!("cannot show the file: {error}"),
            }
        });
    });
    made
}

#[component]
pub fn FilePage(agent: AgentId) -> Element {
    let phone: Phone = use_context();
    let head = use_memo(move || file_view::head(&phone.state.read(), agent));
    let wrap = use_memo(move || phone.state.read().prefs.file_view.wrap);
    let made = use_body(agent, file_view::body);
    let gone = use_memo(move || !phone.state.read().agents.contains_key(&agent));
    if gone() {
        return rsx! {
            AgentGone { lead: Lead::Back }
        };
    }
    let Some(head) = head() else {
        return rsx! {
            AppBar { title: String::new(), lead: Lead::Back }
            main { class: "page-scroll",
                Empty {
                    icon: IconKind::File,
                    title: "No file is open",
                    text: "A path in the chat, or a file of the agent's folder, opens here.",
                }
            }
        };
    };
    // A text of the file or the mode shown before is no answer for this one.
    let body = made().filter(|made| made.path == head.path && made.mode == head.mode);
    let body = body.map_or_else(
        || {
            Arc::new(Body {
                length: None,
                notes: Vec::new(),
                content: Content::Loading,
            })
        },
        |made| made.body,
    );
    let mut words = head.words.clone();
    words.extend(body.length.clone());
    let key = format!("{} {:?} {:?}", head.path.display(), head.line, head.mode);
    rsx! {
        AppBar {
            title: head.name.clone(),
            lead: Lead::Back,
            mono: true,
            sub: rsx! {
                if let Some(counts) = head.counts {
                    LineCountsView { counts }
                }
                span { class: "place", title: "{head.full}", {words.join(" · ")} }
            },
            TabsButton { agent }
        }
        if head.kind == FileKind::Text {
            FileBar { agent, head: head.clone(), wrap: wrap() }
        }
        for key in [key] {
            FileStage {
                key: "{key}",
                agent,
                head: head.clone(),
                wrap: wrap(),
                body: Arc::clone(&body),
            }
        }
    }
}

/// The file and its foot, with what the user picks in it. A new file, mode or line mounts it afresh.
#[component]
fn FileStage(agent: AgentId, head: FileHead, wrap: bool, body: Arc<Body>) -> Element {
    let phone: Phone = use_context();
    let path = head.path.clone();
    let pick = use_signal(|| FilePick::new(&path));
    let lines = match &body.content {
        Content::Lines(lines) => Arc::clone(&lines.numbered),
        _ => Arc::default(),
    };
    let marks = file_quotes::marks(&phone.drafts.read(), agent, &path, &lines);
    let editing = marks.iter().find(|mark| mark.editing);
    let commented = editing.map(|mark| mark.lines.last());
    let field = use_memo(use_reactive!(|path| {
        let drafts = phone.drafts.read();
        quotes_view::field(&drafts, agent).is_some_and(|field| field.file == Some(path))
    }));
    let picked = pick().lines();
    let page = format!("file-{}", agent.get());
    let by_words = pick().by_words();
    let looks = LineLooks { picked, marks };
    let quotable = !lines.is_empty();
    rsx! {
        div { class: "file-stage",
            FileBody {
                agent,
                id: page.clone(),
                path: path.clone(),
                line: head.line,
                wrap,
                by_lines: !by_words,
                looks,
                body,
            }
            if quotable {
                FileQuoteLayer { agent, path: path.clone(), page, pick, commented }
            }
        }
        QuoteField { agent, file: Some(path.clone()) }
        // A PDF is not read, so there is nothing to read again.
        if head.kind != FileKind::Pdf {
            div { class: if field() { "foot-dock away" } else { "foot-dock" }, inert: field().then_some(true),
                div { class: "foot-clip",
                    if let Some(picked) = picked {
                        PickFoot { agent, path, lines, picked, pick }
                    } else {
                        FileFoot { agent, head }
                    }
                }
            }
        }
    }
}

#[component]
fn FileBar(agent: AgentId, head: FileHead, wrap: bool) -> Element {
    let phone: Phone = use_context();
    let preview = head.mode == ViewMode::Preview;
    let three = head.modes.len() > 2;
    let path = head.path.clone();
    // The file's whole text, in the diff and the preview too.
    let (copied, copy) = use_copy(move || {
        let state = phone.state.peek();
        match state.agents.get(&agent)?.files.get(&path)? {
            Loadable::Loaded(FileRead::Text { text, .. }) => Some(text.clone()),
            _ => None,
        }
    });
    rsx! {
        div { class: "file-bar",
            div { class: "segmented", role: "group", aria_label: "View mode",
                for (choice , name) in head.modes {
                    button {
                        key: "{name}",
                        class: if choice == head.mode { "segment chosen" } else { "segment" },
                        r#type: "button",
                        aria_pressed: choice == head.mode,
                        onclick: move |_| {
                            phone.update(|state, _| actions::set_view_mode(state, agent, choice));
                        },
                        "{name}"
                    }
                }
            }
            span { class: "spacer" }
            // Three modes and two buttons leave it no room.
            if !three {
                span { class: "read-only-chip", "Read-only" }
            }
            TapButton {
                icon: IconKind::Wrap,
                label: if preview { "The preview always wraps" } else { "Wrap long lines" },
                pressed: wrap && !preview,
                disabled: preview,
                onclick: move |()| phone.update(|state, _| actions::toggle_wrap(state)),
            }
            TapButton {
                icon: if copied { IconKind::Check } else { IconKind::Copy },
                label: if copied { "Copied" } else { "Copy the file's text" },
                onclick: move |()| copy.call(()),
            }
        }
    }
}

/// What the file shows, at its top or on its line. `by_lines`: a long press picks a line, where it
/// would select text.
#[component]
fn FileBody(
    agent: AgentId,
    id: String,
    path: PathBuf,
    line: Option<u32>,
    wrap: bool,
    by_lines: bool,
    looks: LineLooks,
    body: Arc<Body>,
) -> Element {
    let content = match &body.content {
        Content::Loading => rsx! {
            div { class: "file-loading", role: "status", aria_label: "Loading the file",
                for (at , width) in LOADING_LINE_WIDTHS.iter().enumerate() {
                    span { key: "{at}", class: "skeleton", style: "width: {width}%" }
                }
            }
        },
        Content::Nothing => rsx! {},
        Content::Choices(files) => rsx! {
            Choices { agent, name: path, line, files: files.clone() }
        },
        Content::IgnoredChoices { files, cut_short } => rsx! {
            IgnoredChoices { agent, name: path, line, files: files.clone(), cut_short: *cut_short }
        },
        Content::NotFound(not_found) => rsx! {
            NotFoundCard { agent, path, not_found: not_found.clone() }
        },
        Content::Image(image) => rsx! {
            div { class: "file-image",
                Thumbnail { image: Arc::clone(image), size: ThumbnailSize::Message }
            }
        },
        Content::Pdf => rsx! {
            Empty {
                icon: IconKind::File,
                title: "A PDF does not open here",
                text: "Open it in the desktop app.",
            }
        },
        Content::Preview { blocks, more } => rsx! {
            div { class: "file-preview",
                LongMarkdown { agent, blocks: Arc::clone(blocks) }
                MoreLines { more: *more }
            }
        },
        Content::Lines(lines) => rsx! {
            LinesView { agent, lines: lines.clone(), line, looks }
        },
    };
    rsx! {
        main {
            id: "{id}",
            class: if wrap { "file-scroll wrap" } else { "file-scroll" },
            class: if by_lines { "by-lines" },
            for (at , note) in body.notes.iter().enumerate() {
                p { key: "{at}", class: "file-note", "{note}" }
            }
            {content}
        }
    }
}

#[component]
fn MoreLines(more: usize) -> Element {
    if more == 0 {
        return rsx! {};
    }
    rsx! {
        div { class: "lines-not-shown", "{render::lines_not_shown(more)}" }
    }
}

#[component]
fn LinesView(agent: AgentId, lines: Lines, line: Option<u32>, looks: LineLooks) -> Element {
    let Lines {
        groups,
        columns,
        digits,
        signs,
        numbered: _,
    } = lines;
    let drawn = use_growing(groups.len(), FIRST_GROUPS, MORE_GROUPS);
    rsx! {
        div {
            class: if signs { "code-lines signs" } else { "code-lines" },
            style: "--columns: {columns}; --digits: {digits}",
            for (at , group) in groups.into_iter().take(drawn).enumerate() {
                GroupView { key: "{at}", agent, group, line, looks: looks.clone() }
            }
        }
    }
}

/// A group's blocks. Those near the marked line, or the first ones, draw at once.
#[component]
fn GroupView(agent: AgentId, group: Group, line: Option<u32>, looks: LineLooks) -> Element {
    // Edits that show on their own have no line numbers to mark.
    let numbered = group.title.is_none();
    let line = line.filter(|_| numbered);
    let start = line.and_then(|line| group.block_of(line)).unwrap_or(0);
    let count = group.blocks.len();
    let reach = use_growing(count, FIRST_BLOCKS, MORE_BLOCKS);
    rsx! {
        if let Some(title) = &group.title {
            div { class: "edit-title", "{title}" }
        }
        div { class: if group.title.is_some() { "diff-rows unnumbered" } else { "diff-rows" },
            for (at , rows) in group.blocks.iter().enumerate() {
                LineBlock {
                    key: "{at}",
                    agent,
                    rows: Arc::clone(rows),
                    line,
                    numbered,
                    looks: looks.on(rows),
                    drawn: at.abs_diff(start) < reach,
                }
            }
        }
        MoreLines { more: group.more }
    }
}

/// Some lines in a row, or their room until they are drawn.
#[component]
fn LineBlock(
    agent: AgentId,
    rows: Arc<Vec<DiffRow>>,
    line: Option<u32>,
    numbered: bool,
    looks: LineLooks,
    drawn: bool,
) -> Element {
    let count = rows.len();
    if !drawn {
        return rsx! {
            div { style: "height: calc({count} * var(--code-line))" }
        };
    }
    rsx! {
        div { class: "line-block", style: "--lines: {count}",
            for (at , row) in rows.iter().enumerate() {
                LineView {
                    key: "{at}",
                    agent,
                    row: row.clone(),
                    marked: line.is_some_and(|line| file_view::is_line(row, line)),
                    place: file_view::new_number(row).filter(|_| numbered),
                    look: file_view::new_number(row).map(|line| looks.class(line)).unwrap_or_default(),
                    pins: file_view::new_number(row).map(|line| looks.ending(line)).unwrap_or_default(),
                }
            }
        }
    }
}

/// A row. `place`: its number for the page's script, for a line that can be quoted.
#[component]
fn LineView(
    agent: AgentId,
    row: DiffRow,
    marked: bool,
    place: Option<u32>,
    look: &'static str,
    pins: Vec<FileMark>,
) -> Element {
    let number = file_view::number(&row);
    let line = match row {
        DiffRow::Folded { lines } => {
            let text = render::unchanged_lines(lines);
            return rsx! {
                div { class: "diff-row folded", "{text}" }
            };
        }
        DiffRow::Line(line) => line,
    };
    let (kind, sign, word) = match line.kind {
        LineKind::Context => ("", "", ""),
        LineKind::Added => (" added", "+", " word-added"),
        LineKind::Removed => (" removed", "-", " word-removed"),
    };
    let number = number.map(|number| number.to_string()).unwrap_or_default();
    // The style sheet draws the number and the sign, so that a copy of the text leaves them out.
    let content = rsx! {
        span { class: "line-gutter", aria_hidden: true,
            span { class: "line-number", "data-text": "{number}" }
            span { class: "line-sign", "data-text": "{sign}" }
        }
        span { class: "line-text",
            for segment in line.segments {
                span {
                    class: "{segment.class.css_class()}",
                    class: if segment.emphasized { "{word}" },
                    "{segment.text}"
                }
            }
        }
        if !pins.is_empty() {
            LinePins { agent, marks: pins }
        }
    };
    if marked {
        return rsx! {
            div {
                class: "diff-row marked{kind}{look}",
                "data-line": place,
                onmounted: move |_| {
                    document::eval(MARK_SCRIPT);
                },
                {content}
            }
        };
    }
    rsx! {
        div { class: "diff-row{kind}{look}", "data-line": place, {content} }
    }
}

/// The files that may be the one named, for the user to pick one.
#[component]
fn Choices(agent: AgentId, name: PathBuf, line: Option<u32>, files: Vec<Choice>) -> Element {
    let phone: Phone = use_context();
    rsx! {
        div { class: "file-choices",
            for file in files {
                ChoiceRow {
                    key: "{file.path.display()}",
                    file: file.clone(),
                    details: None,
                    onclick: {
                        let name = name.clone();
                        move |()| {
                            let (name, path) = (name.clone(), file.path.clone());
                            phone.update(|state, own| own.pick_file(state, agent, &name, path, line));
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn IgnoredChoices(
    agent: AgentId,
    name: PathBuf,
    line: Option<u32>,
    files: Vec<FoundFile>,
    cut_short: bool,
) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let folder = {
        let state = phone.state.peek();
        let entry = state.agents.get(&agent);
        entry
            .map(|entry| entry.summary.folder.clone())
            .unwrap_or_default()
    };
    rsx! {
        div { class: "file-choices",
            if cut_short {
                p { class: "file-note", "{CUT_SHORT_NOTE}" }
            }
            for found in files {
                ChoiceRow {
                    key: "{found.path.display()}",
                    file: file_view::choice(&folder, &found.path),
                    details: file_lookup::details(&found, now()),
                    onclick: {
                        let name = name.clone();
                        move |()| {
                            let (name, path) = (name.clone(), found.path.clone());
                            phone
                                .update(|state, own| {
                                    own.pick_ignored_file(state, agent, &name, path, line);
                                });
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn ChoiceRow(file: Choice, details: Option<String>, onclick: EventHandler<()>) -> Element {
    rsx! {
        button { class: "file-choice", r#type: "button", onclick: move |_| onclick.call(()),
            Icon { kind: IconKind::File, size: 18 }
            span { class: "choice-text",
                span { class: "choice-name", "{file.name}" }
                if !file.folder.is_empty() {
                    span { class: "choice-sub", "{file.folder}" }
                }
                if let Some(details) = details {
                    span { class: "choice-sub", "{details}" }
                }
            }
        }
    }
}

/// A name no file was found for: where the lookup looked, and what to do next.
#[component]
fn NotFoundCard(agent: AgentId, path: PathBuf, not_found: NotFound) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let Card {
        lead, checks, next, ..
    } = Card::of(&not_found, now());
    let act = move |next: Next, path: &Path| match next {
        Next::SearchAll => {
            phone
                .change(|state, _| actions::search_ignored(state, agent, path, IgnoredSearch::All));
        }
        Next::SearchLonger => {
            phone.change(|state, _| {
                actions::search_ignored(state, agent, path, IgnoredSearch::Longer)
            });
        }
        Next::Stop => phone.update(|state, _| actions::stop_search(state, agent, path)),
        Next::Ask => {
            phone.change_with_drafts(|state, drafts| {
                actions::ask_where_file_is(state, drafts, agent, path);
                Vec::new()
            });
            phone.update(|state, own| own.back_to_chat(state, agent));
        }
    };
    let asked = path.clone();
    rsx! {
        div { class: "file-lookup",
            span { class: "lookup-lead", role: "status", "{lead}" }
            ul { class: "lookup-checks", aria_label: "Where the app looked",
                for (at , check) in checks.into_iter().enumerate() {
                    li { key: "{at}",
                        CheckMark { mark: check.mark }
                        span { "{check.text}" }
                    }
                }
            }
            Button {
                kind: match next {
                    Next::SearchAll | Next::SearchLonger => ButtonKind::Primary,
                    Next::Stop | Next::Ask => ButtonKind::Plain,
                },
                onclick: move |()| act(next, &path),
                if next == Next::Stop {
                    span { class: "stop-square", aria_hidden: true }
                }
                "{next.label()}"
            }
            if next == Next::SearchLonger {
                Button { kind: ButtonKind::Plain, onclick: move |()| act(Next::Ask, &asked),
                    "{Next::Ask.label()}"
                }
            }
        }
    }
}

#[component]
fn CheckMark(mark: Mark) -> Element {
    let (class, label) = match mark {
        Mark::Done => ("lookup-mark done", "Done"),
        Mark::NotYet => ("lookup-mark", "Not yet"),
        Mark::Running => ("lookup-mark", "Running"),
        Mark::Partly => ("lookup-mark partly", "Not all"),
    };
    rsx! {
        span { class, role: "img", aria_label: label,
            match mark {
                Mark::Done => rsx! { Icon { kind: IconKind::Check, size: 14 } },
                Mark::NotYet => rsx! { Icon { kind: IconKind::Circle, size: 14 } },
                Mark::Running => rsx! { span { class: "spinner" } },
                Mark::Partly => rsx! { Icon { kind: IconKind::Warning, size: 14 } },
            }
        }
    }
}

/// When the text was read, with Reload, or the quotes that wait in the message, with the way to it.
/// Under a diff, its place among the changed files, with the arrows to the previous and the next
/// one.
#[component]
fn FileFoot(agent: AgentId, head: FileHead) -> Element {
    let phone: Phone = use_context();
    let Clock(now) = use_context();
    let freshness = use_memo(move || {
        let state = phone.state.read();
        let view = state.ui.file_view_in(agent, Dock::Side)?;
        let entry = state.agents.get(&agent)?;
        entry.file_freshness.get(&view.path).cloned()
    });
    let read = freshness().and_then(|freshness| ReadState::of(&freshness, now()));
    let reading = read == Some(ReadState::Reading);
    let words = read.as_ref().map(ReadState::words).unwrap_or_default();
    let reload = move |()| phone.update(|state, _| file_reread::reread(state, agent));
    let waiting = use_memo(move || quotes_view::waiting(&phone.drafts.read(), agent));
    let to_chat = move |()| phone.update(|state, own| own.back_to_chat(state, agent));
    let Some(change) = head.change else {
        if let Some(waiting) = waiting() {
            return rsx! {
                footer { class: "page-foot file-foot",
                    span { class: "foot-words", "{waiting}" }
                    Button { kind: ButtonKind::Quiet, onclick: to_chat,
                        Icon { kind: IconKind::Message, size: 16 }
                        "Go to the chat"
                    }
                }
            };
        }
        return rsx! {
            footer { class: "page-foot file-foot",
                span { class: "foot-words", "{words}" }
                Button { kind: ButtonKind::Quiet, busy: reading, onclick: reload,
                    if !reading {
                        Icon { kind: IconKind::Reconnect, size: 16 }
                    }
                    "Reload"
                }
            }
        };
    };
    let go = move |to: Option<PathBuf>| {
        if let Some(path) = to {
            phone.update(|state, own| own.open_change(state, agent, path));
        }
    };
    let waiting = waiting();
    let is_waiting = waiting.is_some();
    let place = if is_waiting {
        change.place()
    } else {
        change.words()
    };
    let (previous, next) = (change.previous, change.next);
    rsx! {
        footer { class: "page-foot file-foot",
            span { class: "foot-words",
                "{place}"
                span { class: "foot-read", {waiting.unwrap_or_else(|| words.to_owned())} }
            }
            if is_waiting {
                TapButton { icon: IconKind::Message, label: "Go to the chat", onclick: to_chat }
            }
            TapButton { icon: IconKind::Reconnect, label: "Reload", busy: reading, onclick: reload }
            TapButton {
                icon: IconKind::ArrowLeft,
                label: "Previous changed file",
                disabled: previous.is_none(),
                onclick: move |()| go(previous.clone()),
            }
            TapButton {
                icon: IconKind::ArrowRight,
                label: "Next changed file",
                disabled: next.is_none(),
                onclick: move |()| go(next.clone()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use cockpit_app::sample::{ERROR_FILE, LEXER_FILE};

    use super::*;
    use crate::demo;
    use crate::phone::testing;
    use crate::ui::growing::testing::first_edits;

    /// Makes the lexer's text only once the test lets it.
    #[derive(Clone)]
    struct SlowLexer {
        agent: AgentId,
        started: Arc<AtomicBool>,
        may_end: Arc<Mutex<mpsc::Receiver<()>>>,
        ended: Arc<AtomicBool>,
        made: Rc<RefCell<Option<Made>>>,
    }

    #[expect(non_snake_case, reason = "a component")]
    fn SlowPage() -> Element {
        let slow: SlowLexer = use_context();
        let started = Arc::clone(&slow.started);
        let (may_end, ended) = (Arc::clone(&slow.may_end), Arc::clone(&slow.ended));
        let made = use_body(slow.agent, move |source| {
            if source.path == Path::new(LEXER_FILE) {
                started.store(true, Ordering::Relaxed);
                may_end.lock().unwrap().recv().unwrap();
                ended.store(true, Ordering::Relaxed);
            }
            file_view::body(source)
        });
        slow.made.replace(made());
        rsx! {}
    }

    #[tokio::test]
    async fn a_text_made_too_late_does_not_take_the_place_of_the_shown_one() {
        let (mut state, mut own, agent) = demo::opened();
        own.open_file(&mut state, agent, LEXER_FILE.into(), None);
        demo::settle(&mut state);
        let (ends, may_end) = mpsc::channel();
        let slow = SlowLexer {
            agent,
            started: Arc::default(),
            may_end: Arc::new(Mutex::new(may_end)),
            ended: Arc::default(),
            made: Rc::default(),
        };
        let mut dom = testing::dom(state, own, SlowPage).with_root_context(slow.clone());
        dom.rebuild_in_place();
        let phone = testing::phone(&dom);
        testing::run_until(&mut dom, || slow.started.load(Ordering::Relaxed)).await;
        let shown = || slow.made.borrow().as_ref().map(|made| made.path.clone());

        dom.in_scope(ScopeId::APP, || {
            phone.update(|state, own| {
                own.open_file(state, agent, ERROR_FILE.into(), None);
                demo::settle(state);
            });
        });
        testing::run_until(&mut dom, || shown().is_some()).await;
        ends.send(()).unwrap();
        testing::run_until(&mut dom, || slow.ended.load(Ordering::Relaxed)).await;
        testing::run_for(&mut dom, Duration::from_millis(200)).await;

        assert_eq!(shown().as_deref(), Some(Path::new(ERROR_FILE)));
    }

    #[test]
    fn many_edits_apart_draw_a_part_at_a_time() {
        let draws = |count: usize| {
            let group = Group {
                title: Some("An edit".to_owned()),
                blocks: vec![Arc::new(vec![DiffRow::Folded { lines: 3 }])],
                more: 0,
            };
            let lines = Lines {
                groups: vec![group; count],
                columns: 1,
                digits: 1,
                signs: true,
                numbered: Arc::default(),
            };
            let props = LinesViewProps {
                agent: AgentId::new(1),
                lines,
                line: None,
                looks: LineLooks::default(),
            };
            first_edits(LinesView, props)
        };

        assert_eq!(draws(1_000), draws(FIRST_GROUPS));
    }

    #[test]
    fn the_file_of_an_agent_that_is_gone_says_so() {
        let (state, own, _) = demo::opened();
        let mut dom = testing::dom(state, own, || {
            rsx! {
                FilePage { agent: AgentId::new(9_999) }
            }
        });

        let edits = format!("{:?}", dom.rebuild_to_vec().edits);

        assert!(edits.contains("The agent is gone"), "{edits}");
    }
}
