//! The terminal emulator behind the session pane.
//!
//! A thin face over `alacritty_terminal`, so that `session_pane` knows what it
//! needs from an emulator and nothing about which one it is. It replaced
//! `vt100`, whose grid pads and truncates on resize: narrowing the window cut
//! the tail off every line already on it, and widening did not bring it back
//! (#55). This one rewraps, as the terminals people run the app in do.
//!
//! Only the grid half of the crate is used. It can also own a PTY, an event
//! loop, a selection and a clipboard; here the bytes come from russh and the
//! keys go out through `vt_input`, and the rest stays untouched.

use std::time::Duration;

use alacritty_terminal::Term;
use alacritty_terminal::event::VoidListener;
pub use alacritty_terminal::grid::Scroll;
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Timeout};
use ratatui::buffer::{Buffer, Cell as ScreenCell};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::tui::theme;

pub struct Emulator {
    /// `VoidListener` drops what the emulator would say back: titles, clipboard
    /// writes, and the answers to queries such as `ESC[6n`.
    term: Term<VoidListener>,
    parser: Processor<NoSync>,
}

impl Emulator {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let config = Config {
            scrolling_history: scrollback,
            // `vt_input` speaks the legacy encoding only, so a program must
            // not be told it may ask for another one.
            kitty_keyboard: false,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        Self { term: Term::new(config, &Size::new(cols, rows), VoidListener), parser: Processor::new() }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Rewraps the primary screen and its scrollback. The alternate screen is
    /// only cropped or padded, because the program drawing it repaints it.
    ///
    /// The grids are taken out and resized here rather than by `Term::resize`,
    /// which is left with the tab stops and the scroll region: see [`rewrap`]
    /// for what it does to a screen that is not full.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let size = Size::new(cols, rows);
        if (size.screen_lines(), size.columns()) == (self.term.screen_lines(), self.term.columns()) {
            return;
        }
        // Only the active grid can be reached, so the program's is set aside
        // while the shell's is worked on.
        let program = self.alternate_screen().then(|| {
            let grid = self.take_grid();
            self.term.swap_alt();
            grid
        });
        let mut shell = self.take_grid();
        rewrap(&mut shell, &size);
        self.term.resize(Size::new(cols, rows));
        *self.term.grid_mut() = shell;
        if let Some(mut grid) = program {
            self.term.swap_alt();
            grid.resize(false, size.screen_lines(), size.columns());
            *self.term.grid_mut() = grid;
        }
    }

    /// Leaves a blank grid of the same size behind.
    fn take_grid(&mut self) -> Grid<Cell> {
        let blank = Grid::new(self.term.screen_lines(), self.term.columns(), 0);
        std::mem::replace(self.term.grid_mut(), blank)
    }

    /// Moves the view over the scrollback.
    ///
    /// Anywhere but at the bottom the grid holds the view on the rows it is
    /// showing while new ones arrive; at the bottom it follows them.
    pub fn scroll(&mut self, to: Scroll) {
        self.term.scroll_display(to);
    }

    pub fn alternate_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// DECCKM: whether the arrows should be sent as `ESC O A`.
    pub fn application_cursor(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
    }

    /// Paints the visible rows into `area`, and the cursor in `cursor`.
    pub fn render(&self, area: Rect, buf: &mut Buffer, cursor: Style) {
        let grid = self.term.grid();
        // Rows above the screen are negative lines, so looking back is a
        // subtraction.
        let offset = grid.display_offset() as i32;
        let rows = area.height.min(grid.screen_lines() as u16);
        let cols = area.width.min(grid.columns() as u16);
        for y in 0..rows {
            let line = &grid[Line(i32::from(y) - offset)];
            for x in 0..cols {
                paint(&line[Column(usize::from(x))], &mut buf[(area.x + x, area.y + y)]);
            }
        }

        let at = grid.cursor.point;
        let row = at.line.0 + offset;
        if self.term.mode().contains(TermMode::SHOW_CURSOR) && row < i32::from(rows) && at.column.0 < usize::from(cols) {
            let cell = &mut buf[(area.x + at.column.0 as u16, area.y + row as u16)];
            if cell.symbol() == " " {
                cell.set_symbol("\u{2588}").set_style(cursor);
            } else {
                cell.set_style(Style::default().add_modifier(Modifier::REVERSED));
            }
        }
    }

    /// The visible text, with a wrapped line joined back into one.
    #[cfg(test)]
    pub fn contents(&self) -> String {
        use alacritty_terminal::index::Point;
        let grid = self.term.grid();
        let top = Line(-(grid.display_offset() as i32));
        let bottom = top + (grid.screen_lines() - 1);
        self.term.bounds_to_string(Point::new(top, Column(0)), Point::new(bottom, grid.last_column())).trim_end().to_string()
    }
}

/// Resizes a primary screen, keeping its first row where it is while the text
/// still fits.
///
/// `Grid::resize` holds the last row of the screen in place instead. On a full
/// screen that is right. On one with blank rows under the prompt it pushes the
/// top of the text into the scrollback to keep those rows: narrow the window
/// just after logging in and the banner is gone, with the pane half empty.
fn rewrap(grid: &mut Grid<Cell>, size: &Size) {
    let (rows, cols) = (size.screen_lines(), size.columns());
    let cursor = grid.cursor.point.line.0 as usize;
    let used = (cursor + 1..grid.screen_lines()).rev().find(|&y| !grid[Line(y as i32)].is_clear()).unwrap_or(cursor) + 1;
    if used == grid.screen_lines() {
        return grid.resize(true, rows, cols);
    }

    // The same rows without a scrollback behind them show where the cursor
    // belongs, counted from the first row.
    let mut alone = Grid::<Cell>::new(used, grid.columns(), used * grid.columns());
    for y in (0..used).map(|y| Line(y as i32)) {
        alone[y] = grid[y].clone();
    }
    alone.cursor = grid.cursor.clone();
    alone.resize(true, used, cols);
    let wanted = (alone.cursor.point.line.0 + alone.history_size() as i32).min(rows as i32 - 1);

    // Rows added below must not take the background of the text being written.
    let template = std::mem::take(&mut grid.cursor.template);
    grid.resize(true, used, grid.columns());
    grid.resize(true, used, cols);
    grid.resize(true, rows, cols);
    // Growing fills the screen from the scrollback first. What was not on the
    // screen before goes back there.
    let surplus = grid.cursor.point.line.0 - wanted;
    if surplus > 0 {
        grid.scroll_up(&(Line(0)..Line(rows as i32)), surplus as usize);
        grid.cursor.point.line -= surplus as usize;
        grid.saved_cursor.point.line = Line((grid.saved_cursor.point.line.0 - surplus).max(0));
    }
    grid.cursor.template = template;
}

/// One emulator cell onto one screen cell.
///
/// A default cell comes out as the terminal's own default, not the app's
/// palette — see the module doc of `session_pane`.
fn paint(from: &Cell, to: &mut ScreenCell) {
    // The second half of a wide character is a cell of its own here and is
    // skipped by ratatui, which measures the first. A tab is kept in the grid
    // as the character itself, and printing one would move the real cursor.
    let spacer = from.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
    if spacer || from.c == '\t' {
        to.set_char(' ');
    } else if let Some(marks) = from.zerowidth().filter(|marks| !marks.is_empty()) {
        to.set_symbol(&std::iter::once(from.c).chain(marks.iter().copied()).collect::<String>());
    } else {
        to.set_char(from.c);
    }

    let mut modifier = Modifier::empty();
    for (flag, wanted) in [
        (Flags::BOLD, Modifier::BOLD),
        (Flags::ITALIC, Modifier::ITALIC),
        (Flags::ALL_UNDERLINES, Modifier::UNDERLINED),
        (Flags::INVERSE, Modifier::REVERSED),
        (Flags::DIM, Modifier::DIM),
        (Flags::HIDDEN, Modifier::HIDDEN),
        (Flags::STRIKEOUT, Modifier::CROSSED_OUT),
    ] {
        if from.flags.intersects(flag) {
            modifier |= wanted;
        }
    }
    to.set_style(Style::reset().fg(theme::remote(from.fg)).bg(theme::remote(from.bg)).add_modifier(modifier));
}

struct Size {
    cols: u16,
    rows: u16,
}

impl Size {
    /// A wide character needs two columns, and the grid needs a row.
    fn new(cols: u16, rows: u16) -> Self {
        Self { cols: cols.max(2), rows: rows.max(1) }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.cols)
    }
}

/// Turns synchronized updates (mode 2026) off.
///
/// The stock handler holds everything after the opening sequence until the
/// closing one, or until somebody calls back when its timeout is up. Nothing
/// here would: a program that died half way through an update would leave the
/// pane frozen on its last frame. Drawing is throttled already.
#[derive(Default)]
struct NoSync;

impl Timeout for NoSync {
    fn set_timeout(&mut self, _: Duration) {}

    fn clear_timeout(&mut self) {}

    fn pending_timeout(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BANNER: &str = "Welcome to Ubuntu 24.04.4 LTS (GNU/Linux 6.8.0-generic x86_64)";

    fn rows(emulator: &Emulator, cols: u16, rows: u16) -> Vec<String> {
        let area = Rect::new(0, 0, cols, rows);
        let mut buf = Buffer::empty(area);
        emulator.render(area, &mut buf, Style::default());
        (0..rows).map(|y| (0..cols).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
    }

    /// The grid keeps a tab as the character. Written to the real terminal it
    /// would move the cursor, and everything after it on the row with it.
    #[test]
    fn a_tab_is_drawn_as_blanks() {
        let mut emulator = Emulator::new(20, 2, 0);
        emulator.feed(b"a\tb\x1b[?25l");
        assert_eq!(rows(&emulator, 20, 2)[0], "a       b");
    }

    #[test]
    fn a_wide_character_takes_two_cells_and_a_combining_mark_none() {
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        let mut emulator = Emulator::new(10, 1, 0);
        emulator.feed("\u{4e2d}e\u{301}x\x1b[?25l".as_bytes());
        emulator.render(area, &mut buf, Style::default());
        let symbols: Vec<&str> = (0..4).map(|x| buf[(x, 0)].symbol()).collect();
        assert_eq!(symbols, ["\u{4e2d}", " ", "e\u{301}", "x"]);
    }

    /// A program that opens a synchronized update and never closes it must not
    /// freeze the pane.
    #[test]
    fn an_unfinished_synchronized_update_is_still_drawn() {
        let mut emulator = Emulator::new(20, 2, 0);
        emulator.feed(b"\x1b[?2026hhalf a frame");
        assert_eq!(emulator.contents(), "half a frame");
    }

    /// What scrolled off is rewrapped along with what is on screen.
    #[test]
    fn the_scrollback_survives_a_resize() {
        let mut emulator = Emulator::new(70, 3, 100);
        emulator.feed(BANNER.as_bytes());
        emulator.feed(b"\r\n1\r\n2\r\n3\r\n4");
        emulator.resize(30, 3);
        emulator.resize(70, 10);
        assert_eq!(emulator.contents(), format!("{BANNER}\n1\n2\n3\n4"));
    }

    /// With room under the prompt, narrowing uses it up rather than scrolling
    /// the top of the screen away, and the prompt stays where typing lands.
    #[test]
    fn a_screen_with_room_left_keeps_its_first_row() {
        let mut emulator = Emulator::new(70, 8, 100);
        emulator.feed(BANNER.as_bytes());
        emulator.feed(b"\r\n$ ");
        emulator.resize(30, 8);
        emulator.feed(b"ls\x1b[?25l");
        let narrow = rows(&emulator, 30, 8);
        assert_eq!(narrow[..4], [BANNER[..30].trim_end(), &BANNER[30..60], &BANNER[60..], "$ ls"]);
        emulator.resize(70, 8);
        emulator.feed(b" -l");
        assert_eq!(rows(&emulator, 70, 8)[..3], [BANNER, "$ ls -l", ""]);
    }

    /// What `clear` took off the screen does not come back with a resize.
    #[test]
    fn a_resize_does_not_undo_a_clear() {
        let mut emulator = Emulator::new(70, 8, 100);
        emulator.feed(b"old 1\r\nold 2\r\nold 3\x1b[H\x1b[2J");
        emulator.feed(BANNER.as_bytes());
        for (cols, rows) in [(30, 8), (70, 8), (70, 12), (40, 6), (70, 8)] {
            emulator.resize(cols, rows);
            assert_eq!(emulator.contents(), BANNER, "at {cols}x{rows}");
        }
    }

    /// Every size down to nothing, on both screens, with wide characters and a
    /// scrollback: the grid's own arithmetic must hold.
    #[test]
    fn no_size_is_too_small() {
        for alternate in [false, true] {
            let mut emulator = Emulator::new(40, 10, 50);
            for n in 0..30 {
                emulator.feed(format!("{n} \u{4e2d}\u{6587} {BANNER}\r\n").as_bytes());
            }
            emulator.feed(b"\x1b[H\x1b[2J");
            emulator.feed(BANNER.as_bytes());
            if alternate {
                emulator.feed(b"\x1b[?1049hvim");
            }
            for (cols, rows) in [(0, 0), (80, 24), (1, 1), (3, 9), (200, 2), (2, 50), (40, 10)] {
                emulator.resize(cols, rows);
                self::rows(&emulator, cols.max(1), rows.max(1));
                emulator.scroll(Scroll::Delta(7));
                self::rows(&emulator, cols.max(1), rows.max(1));
                emulator.feed("x\u{4e2d}".as_bytes());
            }
        }
    }

    /// Opening vim and narrowing the window must not cost the shell its text:
    /// the hidden primary screen is rewrapped too.
    #[test]
    fn a_resize_on_the_alternate_screen_keeps_the_primary_one() {
        let mut emulator = Emulator::new(70, 5, 100);
        emulator.feed(BANNER.as_bytes());
        emulator.feed(b"\x1b[?1049h\x1b[Hvim");
        assert_eq!(emulator.contents(), "vim");
        emulator.resize(30, 5);
        emulator.resize(70, 5);
        emulator.feed(b"\x1b[?1049l");
        assert_eq!(emulator.contents(), BANNER);
    }
}
