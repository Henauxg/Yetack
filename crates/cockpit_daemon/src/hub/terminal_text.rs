//! A terminal's kept output as plain text, for an agent that reads the terminal: the output goes
//! through a terminal parser, each part at the size the PTY had when the shell wrote it, and the
//! scrollback and the screen come out as lines.
//!
//! While a full-screen program runs, as `less` or `vim`, the text is that program's screen.
//!
//! An agent that read the text can then read only what changed since: the output goes through
//! the parser twice, cut where the agent read it and whole, and a diff of the two texts finds
//! the first line that changed.

use std::num::NonZeroU16;

use cockpit_protocol::{MAX_TEXT_LINES, TerminalSize, TerminalSizeAt};
use similar::{Algorithm, DiffOp};

/// The rows the parser keeps above the screen. A line wrapped over several rows counts each.
const SCROLLBACK_ROWS: usize = MAX_TEXT_LINES as usize;

/// The lines of the kept output, oldest first, without trailing blanks or the blank lines under
/// the last one. A row the terminal wrapped joins the row after it into one line.
///
/// `output` starts at byte `start` of all the shell wrote, and `sizes` are the sizes the PTY took
/// over it, oldest first.
pub(super) fn lines(output: &[u8], start: u64, sizes: &[TerminalSizeAt]) -> Vec<String> {
    render(output, first_whole_line(output, start), start, sizes).lines
}

/// The lines of the kept output that changed after the shell had written `since` bytes in all,
/// from the first one that changed to the last one, or `None` when none changed. When the change
/// only erased lines at the end, the lines are the last one left. `since` lies within `output`,
/// as [`lines`] takes it.
pub(super) fn changed_lines(
    output: &[u8],
    start: u64,
    sizes: &[TerminalSizeAt],
    since: u64,
) -> Option<Vec<String>> {
    let from = first_whole_line(output, start);
    let cut = usize::try_from(since.saturating_sub(start))
        .unwrap_or(usize::MAX)
        .min(output.len());
    // The first size lays out the start of the output, whatever its offset.
    let sizes_then: Vec<TerminalSizeAt> = sizes
        .first()
        .into_iter()
        .chain(sizes.iter().skip(1).filter(|at| at.offset <= since))
        .copied()
        .collect();
    let then = render(
        output.get(..cut).unwrap_or_default(),
        from.min(cut),
        start,
        &sizes_then,
    );
    let mut now = render(output, from, start, sizes);
    let changed = first_change(&then.lines, &now.lines, now.scrollback_full)?;
    Some(now.lines.split_off(changed))
}

/// The text of some output.
struct Text {
    lines: Vec<String>,
    /// Whether the scrollback holds all the rows it can, so that older rows left its top.
    scrollback_full: bool,
}

/// The text of `output` from byte `from` on, as [`lines`] says.
fn render(output: &[u8], from: usize, start: u64, sizes: &[TerminalSizeAt]) -> Text {
    let first = sizes.first().map_or(DEFAULT_SIZE, |at| at.size);
    let (rows, cols) = dimensions(first);
    let mut parser = vt100::Parser::new(rows, cols, SCROLLBACK_ROWS);
    let mut written = from;
    for at in sizes.iter().skip(1) {
        let until = usize::try_from(at.offset.saturating_sub(start))
            .unwrap_or(usize::MAX)
            .min(output.len());
        if until > written {
            parser.process(output.get(written..until).unwrap_or_default());
            written = until;
        }
        let (rows, cols) = dimensions(at.size);
        parser.screen_mut().set_size(rows, cols);
    }
    parser.process(output.get(written..).unwrap_or_default());
    screen_lines(parser.screen_mut())
}

/// The index in `now` of the first line that differs from `then`, the text of the same output
/// cut earlier, or `None` when the texts are the same.
///
/// Rows only leave the scrollback at its top, once it is full: what differs before the first
/// line both texts share is then rows that left, which are no change. Those rows leave at most
/// one line in `now`, the rest of a wrapped line, so more lines before the first shared one mean
/// that the old text left whole, and the shared line is new output that equals an old line. When
/// lines were only erased, it is the line after them, or the last line when they were at the end.
fn first_change(then: &[String], now: &[String], scrollback_full: bool) -> Option<usize> {
    let ops = similar::capture_diff_slices(Algorithm::Myers, then, now);
    let first_shared = ops.iter().position(|op| matches!(op, DiffOp::Equal { .. }));
    let top = match first_shared {
        Some(shared) if scrollback_full => ops.get(..shared).unwrap_or_default(),
        _ => &[],
    };
    let left = top.iter().map(|op| op.new_range().len()).sum::<usize>() <= 1;
    ops.iter()
        .skip(if left { top.len() } else { 0 })
        .find(|op| !matches!(op, DiffOp::Equal { .. }))
        .map(|op| op.new_range().start.min(now.len().saturating_sub(1)))
}

/// Where to start reading output that begins at byte `start` of all the shell wrote. Past byte 0,
/// the output was cut, maybe inside an escape sequence: it is read from the next line, or with no
/// line feed, from the next escape.
fn first_whole_line(output: &[u8], start: u64) -> usize {
    if start == 0 {
        return 0;
    }
    output
        .iter()
        .position(|&byte| byte == b'\n')
        .map(|feed| feed + 1)
        .or_else(|| output.iter().position(|&byte| byte == ESCAPE))
        .unwrap_or(0)
}

const ESCAPE: u8 = 0x1b;

/// The largest screen the parser takes. A larger PTY is laid out at this size: a parser allocates
/// each cell of its screen.
const MAX_ROWS: u16 = 500;
const MAX_COLS: u16 = 1000;

/// The size of a terminal whose sizes are unknown, as a new PTY's.
const DEFAULT_SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

fn dimensions(size: TerminalSize) -> (NonZeroU16, NonZeroU16) {
    (
        NonZeroU16::new(size.rows.min(MAX_ROWS)).unwrap_or(NonZeroU16::MIN),
        NonZeroU16::new(size.cols.min(MAX_COLS)).unwrap_or(NonZeroU16::MIN),
    )
}

/// The scrollback's rows, then the screen's, joined into lines. The parser shows the scrollback
/// only a screen at a time, so the window moves down it from the top.
fn screen_lines(screen: &mut vt100::Screen) -> Text {
    let rows = usize::from(screen.size().0.get());
    let mut wrapped_rows: Vec<(String, bool)> = Vec::new();
    screen.set_scrollback(usize::MAX);
    let mut above = screen.scrollback();
    let scrollback_full = above >= SCROLLBACK_ROWS;
    while above > 0 {
        screen.set_scrollback(above);
        let taken = above.min(rows);
        wrapped_rows.extend(visible_rows(screen).take(taken));
        above -= taken;
    }
    screen.set_scrollback(0);
    wrapped_rows.extend(visible_rows(screen));
    let mut lines: Vec<String> = Vec::new();
    let mut continues = false;
    for (text, wrapped) in wrapped_rows {
        match lines.last_mut() {
            Some(last) if continues => last.push_str(&text),
            _ => lines.push(text),
        }
        continues = wrapped;
    }
    for line in &mut lines {
        line.truncate(line.trim_end().len());
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    Text {
        lines,
        scrollback_full,
    }
}

/// The rows on screen, at the current place in the scrollback, with whether each wraps into the
/// next one.
fn visible_rows(screen: &vt100::Screen) -> impl Iterator<Item = (String, bool)> + '_ {
    screen
        .rows(0, u16::MAX)
        .zip(0..)
        .map(|(text, row)| (text, screen.row_wrapped(row)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(offset: u64, cols: u16, rows: u16) -> TerminalSizeAt {
        TerminalSizeAt {
            offset,
            size: TerminalSize { cols, rows },
        }
    }

    #[test]
    fn colors_go_and_a_line_rewritten_after_a_return_keeps_its_last_text() {
        let output = b"\x1b[1;32mok\x1b[0m test a\r\n\
            Building 10%\rBuilding 99%\rDone        \r\n\
            \x1b[31merror\x1b[39m: \x1b[4mfailed\x1b[24m\r\n";

        let lines = lines(output, 0, &[size(0, 80, 24)]);

        assert_eq!(lines, ["ok test a", "Done", "error: failed"]);
    }

    #[test]
    fn cursor_moves_and_erases_land_where_the_shell_put_them() {
        // Writes two lines, goes back up to the first, and replaces its end.
        let output = b"first line\r\nsecond line\r\n\x1b[2A\x1b[6Cpart\x1b[K\x1b[2B\r$ ";

        let lines = lines(output, 0, &[size(0, 80, 24)]);

        assert_eq!(lines, ["first part", "second line", "$"]);
    }

    #[test]
    fn scrollback_comes_before_the_screen_and_wrapped_rows_join() {
        let mut output = Vec::new();
        for line in 1..=10 {
            output.extend_from_slice(format!("line {line}\r\n").as_bytes());
        }
        output.extend_from_slice(b"0123456789abcdef\r\n");

        let lines = lines(&output, 0, &[size(0, 8, 4)]);

        let mut expected: Vec<String> = (1..=10).map(|line| format!("line {line}")).collect();
        expected.push("0123456789abcdef".to_owned());
        assert_eq!(lines, expected);
    }

    /// The shell lays its output out for the PTY's size: a prompt drawn at column 70 of a wide
    /// terminal lands there only when that part goes in at the wide size.
    #[test]
    fn each_part_goes_in_at_the_size_it_was_written_at() {
        let narrow = b"ut off\r\nnarrow\r\n".as_slice();
        let wide = b"\x1b[70Gwide".as_slice();
        let output = [narrow, wide].concat();
        let resized = u64::try_from(narrow.len()).unwrap();

        let lines = lines(
            &output,
            100,
            &[size(90, 20, 5), size(100 + resized, 100, 5)],
        );

        assert_eq!(
            lines,
            ["narrow".to_owned(), format!("{}wide", " ".repeat(69))]
        );
    }

    /// A client may give the PTY up to 65,535 rows and columns, and the parser allocates each cell.
    #[test]
    fn the_parser_takes_at_most_a_large_screens_size() {
        let huge = TerminalSize {
            cols: u16::MAX,
            rows: u16::MAX,
        };

        let (rows, cols) = dimensions(huge);

        assert_eq!((rows.get(), cols.get()), (MAX_ROWS, MAX_COLS));
    }

    /// The kept output starts where the oldest bytes were dropped, which can be inside an escape
    /// sequence: the rest of it would show as text.
    #[test]
    fn output_cut_inside_an_escape_sequence_starts_at_the_next_line() {
        let output = b"8;5;196mred\x1b[0m end\r\nnext line\r\n";
        let no_line_feed = b";1H\x1b[2;1Hdrawn";

        let cut = lines(output, 4096, &[size(0, 80, 24)]);
        let whole = lines(output, 0, &[size(0, 80, 24)]);
        let drawn = lines(no_line_feed, 4096, &[size(0, 80, 24)]);

        assert_eq!(cut, ["next line"]);
        assert_eq!(whole, ["8;5;196mred end", "next line"]);
        assert_eq!(drawn, ["", "drawn"]);
    }

    #[test]
    fn no_output_gives_no_line() {
        assert!(lines(b"", 0, &[]).is_empty());
        assert!(lines(b"\r\n\r\n   \r\n", 0, &[size(0, 80, 24)]).is_empty());
    }

    /// The lines that changed after the first `before.len()` bytes of `before` then `after`.
    fn changed(before: &[u8], after: &[u8], sizes: &[TerminalSizeAt]) -> Option<Vec<String>> {
        let output = [before, after].concat();
        let since = u64::try_from(before.len()).unwrap();
        changed_lines(&output, 0, sizes, since)
    }

    #[test]
    fn the_changes_start_at_the_first_line_that_changed() {
        let small = [size(0, 80, 24)];
        let prompt = b"$ cargo build\r\nCompiling shop 10%".as_slice();

        let appended = changed(b"$ ls\r\nCargo.toml\r\n", b"$ cargo build\r\n", &small);
        let rewritten = changed(prompt, b"\rCompiling shop 80%\r\nFinished\r\n", &small);
        let same = changed(prompt, b"\x1b[?25l", &small);

        assert_eq!(appended.unwrap(), ["$ cargo build"]);
        assert_eq!(rewritten.unwrap(), ["Compiling shop 80%", "Finished"]);
        assert_eq!(same, None, "output that leaves the text as it was");
    }

    /// Erased lines show the line that stays before them, or nothing once no text stays.
    #[test]
    fn erased_lines_change_the_text() {
        let small = [size(0, 80, 24)];
        let three = b"a\r\nb\r\nc".as_slice();

        let erased_end = changed(three, b"\x1b[2K\x1b[A\x1b[2K\x1b[A", &small);
        let cleared = changed(three, b"\x1b[H\x1b[2J", &small);

        assert_eq!(erased_end.unwrap(), ["a"]);
        assert_eq!(cleared.unwrap(), Vec::<String>::new());
    }

    /// Once the scrollback is full, each new row pushes the oldest out: those rows are no change,
    /// even when the oldest row left is the rest of a wrapped line.
    #[test]
    fn rows_that_leave_the_top_of_a_full_scrollback_are_no_change() {
        let narrow = [size(0, 10, 4)];
        let mut before = Vec::new();
        for line in 0..SCROLLBACK_ROWS {
            before.extend_from_slice(format!("line {line}\r\n").as_bytes());
        }
        // Wraps over two rows, then the oldest row of it leaves.
        before.extend_from_slice(b"0123456789abcdef\r\n");

        let after = changed(&before, b"new 1\r\nnew 2\r\n", &narrow);
        let unchanged = changed(&before, b"", &narrow);

        assert_eq!(after.unwrap(), ["new 1", "new 2"]);
        assert_eq!(unchanged, None);
    }

    /// Once more rows than the scrollback holds came, no row of the old text stays, but a prompt
    /// or a blank line of the new output can equal one of the old: every line is still a change.
    #[test]
    fn output_that_pushed_every_old_row_out_is_all_change() {
        let narrow = [size(0, 20, 4)];
        let mut before = Vec::new();
        for line in 0..SCROLLBACK_ROWS {
            before.extend_from_slice(format!("old {line}\r\n").as_bytes());
        }
        before.extend_from_slice(b"\r\n$ cargo build\r\n");
        let mut after = Vec::new();
        for line in 0..SCROLLBACK_ROWS + 100 {
            after.extend_from_slice(format!("new {line}\r\n").as_bytes());
        }
        after.extend_from_slice(b"\r\n$ cargo build");
        let output = [before.as_slice(), after.as_slice()].concat();

        let changes = changed(&before, &after, &narrow).unwrap_or_default();
        let now = lines(&output, 0, &narrow);

        assert_eq!(
            (changes.first(), changes.len()),
            (now.first(), now.len()),
            "the first changed line and the count"
        );
    }

    /// Past 256 sizes, the terminal drops the oldest, so the first size it keeps can come after
    /// the cursor: the text at the cursor starts at that size too, as the whole text does.
    #[test]
    fn the_text_at_the_cursor_starts_at_the_first_kept_size() {
        let before = b"$ ls\r\nCargo\r\n\x1b[10;1Hbottom".as_slice();
        let since = u64::try_from(before.len()).unwrap();
        let short = [size(since + 1, 20, 4)];

        let changes = changed(before, b"\r\n$ cargo build", &short);

        assert_eq!(changes.unwrap(), ["$ cargo build"]);
    }
}
