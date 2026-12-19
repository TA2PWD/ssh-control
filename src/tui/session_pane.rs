//! The screen half of the second connect mode: a terminal emulator drawn
//! inside the app's own frame.
//!
//! `ssh::pty_bridge` hands the whole terminal over and copies bytes through
//! it, which is what makes "interactive programs behave exactly as they would
//! under plain `ssh`" true. Drawing a session into a `Rect` means parsing all
//! of it instead, so the two modes are different things and both are kept —
//! this one is for the small operations that are not worth losing the app for.
//!
//! Everything here is synchronous: an `Emulator`, the key-prefix state
//! machine, and the rendering. Nothing awaits and nothing touches russh, the
//! same layering `ssh::sftp::wire` has under `ssh::sftp::client` — the channel
//! and the select loop live in `App::pane_connect_flow`.
//!
//! **The pane's interior is not themed, and cannot be.** `Emulator::render` sets
//! every cell, blanks included, to the colours the remote asked for, with a
//! default cell coming out as the terminal's own default. That is correct: a terminal
//! emulator's job is to show what the remote sent, and repainting `htop` in
//! the app's palette would be the bug. The border, the title and the footer
//! are the app's, so the pane still reads as part of it.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Clear;

use crate::config::SystemInfo;
use crate::i18n::Strings;
use crate::ssh::sysinfo::Usage;
use crate::tui::emulator::{Emulator, Scroll};
use crate::tui::{theme, vt_input, widgets};

/// Rows the emulator keeps above the visible screen.
///
/// The forward report and the `run_on_connect` output are fed in ahead of the
/// shell, and a long script pushes its own start off the top before the first
/// prompt. `Ctrl+B [` is the way back to it (#56). In the full-screen mode that text survives in the
/// terminal's own scrollback, which is why `TerminalGuard`'s `Drop` clears
/// with `ClearType::All` and never `Purge`.
const SCROLLBACK: usize = 1000;

/// How long the first `Esc` is held while waiting to see whether a second one
/// follows.
const ESC_DETACH_WINDOW: Duration = Duration::from_millis(300);

/// Below this there is not enough of a terminal left to run a shell in.
const MIN_PANE_COLS: u16 = 20;
const MIN_PANE_ROWS: u16 = 4;

/// The prefix key, `Ctrl+B`. Chosen for the reason tmux chose it: it is not a
/// key a shell uses for anything a user would miss, and everything behind it
/// is reachable without stealing a plain keystroke from the remote.
const PREFIX: u8 = 0x02;

/// What the pane wants the flow to do with a key.
pub enum PaneOutcome {
    Nothing,
    /// Bytes for the remote, already encoded.
    Send(Vec<u8>),
    /// End the session and go back to the list.
    Detach,
}

/// Where the keyboard is between one key and the next.
enum Prefix {
    /// Every key goes to the remote.
    Idle,
    /// `Ctrl+B` was pressed and the next key is a command.
    Armed,
    /// An `Esc` is being held to see whether a second one follows it.
    EscHeld(Instant),
}

/// Which hint the pane's footer is showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Footer {
    /// Before the shell exists: a `run_on_connect` script is producing the
    /// lines the pane is showing. It offers only what does not need a shell.
    Script,
    Shell,
    /// Never promises `Esc Esc` or the scrollback, neither of which applies.
    AltScreen,
    Prefix,
    PrefixAltScreen,
    Scroll,
}

impl Footer {
    const ALL: [Footer; 6] =
        [Footer::Script, Footer::Shell, Footer::AltScreen, Footer::Prefix, Footer::PrefixAltScreen, Footer::Scroll];

    fn hint(self, strings: &Strings) -> &'static str {
        match self {
            Footer::Script => strings.session_pane_hint_script,
            Footer::Shell => strings.session_pane_hint,
            Footer::AltScreen => strings.session_pane_hint_alt_screen,
            Footer::Prefix => strings.session_pane_prefix_hint,
            Footer::PrefixAltScreen => strings.session_pane_prefix_hint_alt_screen,
            Footer::Scroll => strings.session_pane_hint_scroll,
        }
    }

    /// The footer's rows in a frame `width` wide.
    ///
    /// **Padded to the height of the tallest hint**, which is the whole reason
    /// it takes a width. The footer's height decides the pane's, and the
    /// pane's is the remote PTY's: without the padding, opening vim, scrolling
    /// back or the shell taking over from the script would resize the session
    /// and make the remote repaint.
    pub fn lines(self, width: u16, strings: &Strings) -> Vec<Line<'static>> {
        // The same width `chrome::footer_height` measures against — the
        // block's two border columns are not text.
        let inner = width.saturating_sub(2);
        let height = |lines: &[Line]| widgets::wrapped_height(lines, inner);
        let tallest = Self::ALL.iter().map(|f| height(&[widgets::hint_line(f.hint(strings))])).max().unwrap_or(0);
        let mut lines = vec![widgets::hint_line(self.hint(strings))];
        while height(&lines) < tallest {
            lines.push(Line::from(""));
        }
        lines
    }
}

pub struct SessionPaneState {
    server_name: String,
    emulator: Emulator,
    prefix: Prefix,
    /// Whether the keys move the view instead of going to the remote.
    scrolling: bool,
    dirty: bool,
    /// The totals the one-off probe learned, and the used figures re-read
    /// while the session is open. Title-only, and never persisted: the vault's
    /// snapshot is still written once per connect by `App::finish`, and a save
    /// rewrites the whole encrypted envelope.
    mem_total_bytes: Option<u64>,
    disk_total_bytes: Option<u64>,
    usage: Usage,
}

impl SessionPaneState {
    pub fn new(server_name: String, cols: u16, rows: u16) -> Self {
        Self {
            server_name,
            emulator: Emulator::new(cols, rows, SCROLLBACK),
            prefix: Prefix::Idle,
            scrolling: false,
            dirty: true,
            mem_total_bytes: None,
            disk_total_bytes: None,
            usage: Usage::default(),
        }
    }

    /// Bytes from the remote, straight into the emulator.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.emulator.feed(bytes);
        // A full-screen program has no scrollback to look at, so it takes the
        // keys back.
        if self.alt_screen() {
            self.scrolling = false;
        }
        // Repeated on every feed and not only when the mode ends, because the
        // shell's grid cannot be reached while the program is up: it would
        // come back still scrolled, with nothing left to say so.
        if !self.scrolling {
            self.emulator.scroll(Scroll::Bottom);
        }
        self.dirty = true;
    }

    /// Lines the app produced itself — the forward report, the on-connect
    /// script output — as though the remote had written them.
    ///
    /// `\r\n`, not `\n`: this is a terminal, and a bare line feed moves down a
    /// row without returning to column zero, which stair-steps.
    pub fn feed_line(&mut self, line: &str) {
        self.feed(line.as_bytes());
        self.feed(b"\r\n");
    }

    /// Follows the pane, and tells the emulator before the remote is told.
    ///
    /// What is already on the grid is rewrapped, so narrowing loses nothing and
    /// widening puts a wrapped line back together (#55).
    ///
    /// The grid's width has to stay equal to the width the remote was told:
    /// autowrap happens at the grid edge, so a grid wider than the remote's
    /// idea of the window would let a long line run past the visible area
    /// instead of wrapping into it.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.emulator.resize(cols, rows);
        self.dirty = true;
    }

    /// The totals, from the one-off probe that rides alongside the session.
    ///
    /// A total cannot change between polls, so it is learned once here and the
    /// poll re-reads only what moves — which is the whole reason
    /// `sysinfo::Usage` is not a `SystemInfo`.
    ///
    /// **Its used figures only fill what no poll has answered yet, and this is
    /// not the same as merging them in.** The probe is started at connect and
    /// may take up to `EXEC_TIMEOUT` to answer, while the first poll lands
    /// after `USAGE_POLL_INTERVAL` — so on a slow remote it finishes *second*,
    /// carrying the older reading, and merging it would step the title
    /// backwards once. Seeding the other way round makes whatever is already
    /// here win, because whatever is already here is newer.
    pub fn set_totals(&mut self, info: &SystemInfo) {
        self.mem_total_bytes = info.mem_total_bytes;
        self.disk_total_bytes = info.disk_total_bytes;
        let mut seeded = Usage { mem_used_bytes: info.mem_used_bytes, disk_used_bytes: info.disk_used_bytes };
        seeded.merge(self.usage);
        self.usage = seeded;
        self.dirty = true;
    }

    /// One live reading. Merged rather than replaced, so a poll that answered
    /// half the question leaves the other half showing its last good value.
    pub fn set_usage(&mut self, usage: Usage) {
        self.usage.merge(usage);
        self.dirty = true;
    }

    /// What the pane knows about the machine right now, for the server list to
    /// keep showing after the flow has taken it back.
    pub fn usage(&self) -> Usage {
        self.usage
    }

    /// The title's tail: the figures that move, or nothing at all until the
    /// probe has answered.
    ///
    /// On the title and not the footer, deliberately. The footer is what sizes
    /// the pane — `viewport` counts its wrapped rows — so a line that grows
    /// when the first reading lands would resize the remote PTY mid-session,
    /// and a full-screen program repaints on every one of those.
    fn usage_title(&self, strings: &Strings) -> String {
        let mut title = format!("{}{}", strings.session_pane_title_prefix, self.server_name);
        if let (Some(used), Some(total)) = (self.usage.mem_used_bytes, self.mem_total_bytes) {
            title.push_str("  ·  ");
            title.push_str(&widgets::used_of_total(strings.sysinfo_ram_label, used, total));
        }
        if let (Some(used), Some(total)) = (self.usage.disk_used_bytes, self.disk_total_bytes) {
            title.push_str("  ·  ");
            title.push_str(&widgets::used_of_total(strings.sysinfo_disk_label, used, total));
        }
        title
    }

    /// Whether the remote is on the alternate screen — vim, less, htop.
    ///
    /// The `Esc Esc` hatch is off while it is, because mashing `Esc` is the
    /// ordinary idiom in exactly those programs and a detach closes the
    /// session. `Ctrl+B d` still works everywhere.
    pub fn alt_screen(&self) -> bool {
        self.emulator.alternate_screen()
    }

    /// The footer for the state the pane is in.
    ///
    /// `script_running` is the flow's to know: the pane is fed the script's
    /// lines like any others. The prefix hint is not shown then, because most
    /// of what it offers needs a shell.
    pub fn footer(&self, script_running: bool) -> Footer {
        match (self.scrolling, script_running, matches!(self.prefix, Prefix::Armed), self.alt_screen()) {
            (true, ..) => Footer::Scroll,
            (_, true, ..) => Footer::Script,
            (_, _, true, true) => Footer::PrefixAltScreen,
            (_, _, true, false) => Footer::Prefix,
            (_, _, false, true) => Footer::AltScreen,
            (_, _, false, false) => Footer::Shell,
        }
    }

    /// True once, for each change since the last frame — the flow redraws on
    /// it rather than on every packet.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Lets a held `Esc` expire. Called on the flow's tick, so a lone `Esc`
    /// reaches the remote even when nothing else is typed after it.
    pub fn tick(&mut self, now: Instant) -> PaneOutcome {
        match self.prefix {
            Prefix::EscHeld(at) if now.duration_since(at) >= ESC_DETACH_WINDOW => {
                self.prefix = Prefix::Idle;
                self.dirty = true;
                PaneOutcome::Send(vec![0x1b])
            }
            _ => PaneOutcome::Nothing,
        }
    }

    /// One key, resolved against the prefix state.
    ///
    /// `now` is a parameter rather than an `Instant::now()` inside, so the
    /// window is testable without sleeping — the same discipline that keeps
    /// `ServerSort` threaded per call.
    pub fn handle_key(&mut self, key: KeyEvent, now: Instant) -> PaneOutcome {
        match std::mem::replace(&mut self.prefix, Prefix::Idle) {
            Prefix::Armed => {
                self.dirty = true;
                self.prefix_command(key)
            }
            // The first `Esc` was held rather than sent, so it goes out in
            // front of whatever followed it, in one write. Order is what makes
            // `Esc :wq` work.
            Prefix::EscHeld(at) if now.duration_since(at) < ESC_DETACH_WINDOW => {
                self.dirty = true;
                if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                    // Held rather than sent-then-detached on purpose: a detach
                    // closes the session, and a stray `Esc` delivered to a
                    // shell whose PTY then died is the one outcome nobody can
                    // reason about afterwards.
                    return PaneOutcome::Detach;
                }
                match self.encode(key) {
                    Some(mut bytes) => {
                        bytes.insert(0, 0x1b);
                        PaneOutcome::Send(bytes)
                    }
                    None => PaneOutcome::Send(vec![0x1b]),
                }
            }
            // An expired hold that a key arrived on the same tick as: the
            // `Esc` still goes first, it is simply no longer a detach.
            Prefix::EscHeld(_) => {
                self.dirty = true;
                let mut bytes = vec![0x1b];
                bytes.extend(self.encode(key).unwrap_or_default());
                PaneOutcome::Send(bytes)
            }
            Prefix::Idle => self.idle_key(key, now),
        }
    }

    fn idle_key(&mut self, key: KeyEvent, now: Instant) -> PaneOutcome {
        if key.code == KeyCode::Char('b') && key.modifiers == KeyModifiers::CONTROL {
            self.prefix = Prefix::Armed;
            self.dirty = true;
            return PaneOutcome::Nothing;
        }
        if self.scrolling {
            self.scroll_key(key);
            return PaneOutcome::Nothing;
        }
        // On the alternate screen `Esc` is not held at all: it is the key vim
        // and less are waiting for, and a third of a second of latency on it
        // is the most noticeable delay the pane could introduce.
        if key.code == KeyCode::Esc && key.modifiers.is_empty() && !self.alt_screen() {
            self.prefix = Prefix::EscHeld(now);
            self.dirty = true;
            return PaneOutcome::Nothing;
        }
        match self.encode(key) {
            Some(bytes) => PaneOutcome::Send(bytes),
            None => PaneOutcome::Nothing,
        }
    }

    /// The key after `Ctrl+B`.
    ///
    /// Anything unrecognised is **swallowed**, not forwarded: a prefix key is
    /// a command word, and passing an unknown one through would run it at the
    /// remote's shell prompt — `Ctrl+B q` should do nothing, not quit.
    fn prefix_command(&mut self, key: KeyEvent) -> PaneOutcome {
        match (key.code, key.modifiers) {
            (KeyCode::Char('d'), KeyModifiers::NONE) => PaneOutcome::Detach,
            (KeyCode::Char('b'), KeyModifiers::CONTROL) if !self.scrolling => PaneOutcome::Send(vec![PREFIX]),
            // The modifiers are not looked at: on many keyboard layouts `[`
            // is typed with AltGr, which some terminals report.
            (KeyCode::Char('['), _) if !self.alt_screen() => {
                self.scrolling = true;
                PaneOutcome::Nothing
            }
            _ => PaneOutcome::Nothing,
        }
    }

    /// A key while looking back (#56). None of them reach the remote, which is
    /// what makes plain `PgUp` safe here and nowhere else in the pane.
    ///
    /// Reaching the bottom again follows the output without leaving the mode,
    /// as on the script run screen.
    fn scroll_key(&mut self, key: KeyEvent) {
        self.dirty = true;
        let to = match key.code {
            KeyCode::Up => Scroll::Delta(1),
            KeyCode::Down => Scroll::Delta(-1),
            KeyCode::PageUp => Scroll::PageUp,
            KeyCode::PageDown => Scroll::PageDown,
            KeyCode::Home => Scroll::Top,
            KeyCode::End => Scroll::Bottom,
            KeyCode::Esc | KeyCode::Char('q') => {
                self.scrolling = false;
                Scroll::Bottom
            }
            _ => return,
        };
        self.emulator.scroll(to);
    }

    /// DECCKM comes off the live screen, so the arrows are whatever the
    /// program currently running asked for rather than a guess.
    fn encode(&self, key: KeyEvent) -> Option<Vec<u8>> {
        vt_input::encode(key, self.emulator.application_cursor())
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        // The style rides on the block, which paints it over the whole area
        // after the `Clear` has reset the cells; the emulator then overwrites
        // the interior with the remote's own.
        let block = widgets::panel(&self.usage_title(strings)).style(theme::root());
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        self.emulator.render(inner, frame.buffer_mut(), Style::default().fg(theme::accent()));
    }

    /// The whole frame: the app's header and `footer` around the pane.
    ///
    /// One place for both phases of a pane session and for the tests that
    /// measure it. Each used to call `chrome::render` itself, and all of them
    /// handed it the title *prefix* as the screen name — so the header read
    /// `Session:` and the test frames agreed with it.
    pub fn render_screen(&mut self, frame: &mut Frame, area: Rect, footer: Footer, strings: &Strings) {
        crate::tui::chrome::paint_background(frame, area);
        let footer = footer.lines(area.width, strings);
        let body = crate::tui::chrome::render(frame, area, strings.session_pane_screen, footer, strings);
        self.render(frame, body, strings);
    }
}

/// The size the remote PTY should be, for a frame of `area`.
///
/// `None` when the frame leaves too little to run a shell in — the flow says
/// so and returns *before* connecting, so there is nothing to undo. Free
/// rather than a method for the same reason: there is no `SessionPaneState`
/// yet when the PTY is sized.
///
/// Goes through `chrome::body` and `widgets::panel(..).inner(..)` rather than
/// subtracting borders by hand, and `render` derives its own rect the same
/// way, so the two cannot disagree about what fits. A remote whose idea of the
/// window is wrong is not something the user can see or correct.
pub fn viewport(area: Rect, strings: &Strings) -> Option<(u16, u16)> {
    // Any footer would do: they are all the same height.
    let footer = Footer::Shell.lines(area.width, strings);
    let inner = widgets::panel("").inner(crate::tui::chrome::body(area, &footer));
    (inner.width >= MIN_PANE_COLS && inner.height >= MIN_PANE_ROWS).then_some((inner.width, inner.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ES, RU, TR};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn pane() -> SessionPaneState {
        SessionPaneState::new("web-1".into(), 40, 10)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn sent(outcome: PaneOutcome) -> Option<Vec<u8>> {
        match outcome {
            PaneOutcome::Send(bytes) => Some(bytes),
            PaneOutcome::Nothing => None,
            PaneOutcome::Detach => panic!("expected bytes, got a detach"),
        }
    }

    fn is_detach(outcome: PaneOutcome) -> bool {
        matches!(outcome, PaneOutcome::Detach)
    }

    #[test]
    fn an_ordinary_key_goes_straight_to_the_remote() {
        let mut pane = pane();
        let now = Instant::now();
        assert_eq!(sent(pane.handle_key(key(KeyCode::Char('l')), now)), Some(b"l".to_vec()));
        // The one that would be intercepted by a lesser design: an interrupt
        // is the remote's, not the app's.
        assert_eq!(sent(pane.handle_key(ctrl('c'), now)), Some(vec![0x03]));
    }

    #[test]
    fn the_prefix_swallows_itself_and_sends_on_a_double_press() {
        let mut pane = pane();
        let now = Instant::now();
        assert_eq!(sent(pane.handle_key(ctrl('b'), now)), None, "the prefix is never forwarded on its own");
        assert_eq!(pane.footer(false), Footer::Prefix);
        assert_eq!(sent(pane.handle_key(ctrl('b'), now)), Some(vec![PREFIX]));
        assert_eq!(pane.footer(false), Footer::Shell);
    }

    #[test]
    fn the_prefix_detaches_on_d() {
        let mut pane = pane();
        let now = Instant::now();
        pane.handle_key(ctrl('b'), now);
        assert!(is_detach(pane.handle_key(key(KeyCode::Char('d')), now)));
    }

    /// A prefix key is a command word. Forwarding an unrecognised one would
    /// run it at the remote's shell prompt.
    #[test]
    fn an_unknown_prefix_command_is_swallowed_rather_than_forwarded() {
        let mut pane = pane();
        let now = Instant::now();
        for c in ['q', 'x', 'j'] {
            pane.handle_key(ctrl('b'), now);
            assert_eq!(sent(pane.handle_key(key(KeyCode::Char(c)), now)), None, "Ctrl+B {c}");
            assert_eq!(pane.footer(false), Footer::Shell, "and the prefix is spent either way");
        }
    }

    #[test]
    fn esc_cancels_the_prefix() {
        let mut pane = pane();
        let now = Instant::now();
        pane.handle_key(ctrl('b'), now);
        assert_eq!(sent(pane.handle_key(key(KeyCode::Esc), now)), None);
        assert_eq!(pane.footer(false), Footer::Shell);
    }

    /// A lone `Esc` still has to reach the remote, or the pane would be
    /// useless for vi — it is just late by up to the detach window.
    #[test]
    fn a_lone_escape_is_held_and_then_released() {
        let mut pane = pane();
        let now = Instant::now();
        assert_eq!(sent(pane.handle_key(key(KeyCode::Esc), now)), None);
        assert_eq!(sent(pane.tick(now + Duration::from_millis(100))), None, "still inside the window");
        assert_eq!(sent(pane.tick(now + Duration::from_millis(301))), Some(vec![0x1b]));
        assert_eq!(sent(pane.tick(now + Duration::from_millis(600))), None, "and only once");
    }

    /// The held byte goes out in front of what followed it, in one write, so
    /// `Esc :wq` arrives in the order it was typed.
    #[test]
    fn a_key_after_a_held_escape_flushes_it_first() {
        let mut pane = pane();
        let now = Instant::now();
        pane.handle_key(key(KeyCode::Esc), now);
        assert_eq!(sent(pane.handle_key(key(KeyCode::Char(':')), now + Duration::from_millis(50))), Some(vec![0x1b, b':']));
    }

    #[test]
    fn two_quick_escapes_detach() {
        let mut pane = pane();
        let now = Instant::now();
        pane.handle_key(key(KeyCode::Esc), now);
        assert!(is_detach(pane.handle_key(key(KeyCode::Esc), now + Duration::from_millis(120))));
    }

    #[test]
    fn two_slow_escapes_are_two_escapes() {
        let mut pane = pane();
        let now = Instant::now();
        pane.handle_key(key(KeyCode::Esc), now);
        let late = now + Duration::from_millis(400);
        assert_eq!(sent(pane.handle_key(key(KeyCode::Esc), late)), Some(vec![0x1b, 0x1b]));
    }

    /// No state of the pane may change its size: that would be a window change
    /// for the remote, and the script has to write into the size the shell
    /// inherits.
    #[test]
    fn every_footer_leaves_the_pane_the_same_size() {
        for strings in [&EN, &TR, &ES, &RU] {
            for width in 24..=200 {
                let area = Rect { x: 0, y: 0, width, height: 40 };
                let heights = Footer::ALL.map(|f| crate::tui::chrome::body(area, &f.lines(width, strings)).height);
                assert!(heights.iter().all(|h| *h == heights[0]), "width {width}: {heights:?}");
            }
        }
    }

    fn numbered(pane: &mut SessionPaneState, lines: std::ops::Range<usize>) {
        for n in lines {
            pane.feed_line(&format!("line {n}"));
        }
    }

    fn top(pane: &mut SessionPaneState) -> String {
        drawn(pane, 40, 10)[0].clone()
    }

    fn look_back(pane: &mut SessionPaneState) {
        let now = Instant::now();
        assert_eq!(sent(pane.handle_key(ctrl('b'), now)), None);
        assert_eq!(sent(pane.handle_key(key(KeyCode::Char('[')), now)), None);
    }

    fn press(pane: &mut SessionPaneState, code: KeyCode) {
        assert_eq!(sent(pane.handle_key(key(code), Instant::now())), None, "{code:?} reached the remote");
    }

    /// 30 lines and the row the cursor is on, through a window of 10.
    #[test]
    fn looking_back_moves_over_what_scrolled_off() {
        let mut pane = pane();
        numbered(&mut pane, 0..30);
        assert_eq!(top(&mut pane), "line 21");

        look_back(&mut pane);
        assert_eq!(pane.footer(false), Footer::Scroll);
        assert_eq!(top(&mut pane), "line 21", "entering moves nothing");
        for (code, expected) in [
            (KeyCode::Up, "line 20"),
            (KeyCode::PageUp, "line 10"),
            (KeyCode::Down, "line 11"),
            (KeyCode::Home, "line 0"),
            (KeyCode::Up, "line 0"),
            (KeyCode::PageDown, "line 10"),
            (KeyCode::End, "line 21"),
            (KeyCode::Down, "line 21"),
        ] {
            press(&mut pane, code);
            assert_eq!(top(&mut pane), expected, "after {code:?}");
        }

        for leave in [KeyCode::Esc, KeyCode::Char('q')] {
            press(&mut pane, KeyCode::PageUp);
            press(&mut pane, leave);
            assert_eq!(pane.footer(false), Footer::Shell);
            assert_eq!(top(&mut pane), "line 21", "{leave:?} goes back to the newest line");
            look_back(&mut pane);
        }
    }

    #[test]
    fn output_does_not_move_a_view_that_is_looking_back() {
        let mut pane = pane();
        numbered(&mut pane, 0..30);
        look_back(&mut pane);
        press(&mut pane, KeyCode::Up);
        numbered(&mut pane, 30..40);
        assert_eq!(top(&mut pane), "line 20");

        // Back on the newest line it follows again, still in the mode.
        press(&mut pane, KeyCode::End);
        numbered(&mut pane, 40..50);
        assert_eq!(top(&mut pane), "line 41");
        assert_eq!(pane.footer(false), Footer::Scroll);
    }

    #[test]
    fn nothing_is_sent_while_looking_back_but_the_prefix_still_detaches() {
        let mut pane = pane();
        let now = Instant::now();
        look_back(&mut pane);
        for code in [KeyCode::Char('x'), KeyCode::Enter, KeyCode::Tab, KeyCode::Left] {
            press(&mut pane, code);
        }
        assert_eq!(sent(pane.handle_key(ctrl('c'), now)), None);
        assert_eq!(sent(pane.handle_key(ctrl('b'), now)), None);
        assert_eq!(sent(pane.handle_key(ctrl('b'), now)), None, "not even the prefix itself");
        assert_eq!(pane.footer(false), Footer::Scroll);

        pane.handle_key(ctrl('b'), now);
        assert!(is_detach(pane.handle_key(key(KeyCode::Char('d')), now)));
    }

    /// Outside the mode the same keys are the remote's.
    #[test]
    fn the_scroll_keys_belong_to_the_remote_until_asked_for() {
        let mut pane = pane();
        let now = Instant::now();
        numbered(&mut pane, 0..30);
        assert_eq!(sent(pane.handle_key(key(KeyCode::PageUp), now)), Some(b"\x1b[5~".to_vec()));
        assert_eq!(sent(pane.handle_key(key(KeyCode::Char('[')), now)), Some(b"[".to_vec()));
        assert_eq!(top(&mut pane), "line 21");
    }

    #[test]
    fn a_full_screen_program_has_nothing_to_look_back_at() {
        let mut pane = pane();
        pane.feed(b"\x1b[?1049h");
        look_back(&mut pane);
        assert_eq!(pane.footer(false), Footer::AltScreen);
    }

    /// The program takes the keys back, and the shell is at its newest line
    /// when the program ends rather than silently still scrolled.
    #[test]
    fn a_full_screen_program_starting_ends_the_look_back() {
        let mut pane = pane();
        numbered(&mut pane, 0..30);
        look_back(&mut pane);
        press(&mut pane, KeyCode::Home);
        pane.feed(b"\x1b[?1049h");
        assert_eq!(pane.footer(false), Footer::AltScreen);
        pane.feed(b"\x1b[?1049l");
        assert_eq!(pane.footer(false), Footer::Shell);
        assert_eq!(top(&mut pane), "line 21");
    }

    /// The script's output is the likeliest reason to look back, so it works
    /// before there is a shell too.
    #[test]
    fn a_running_script_can_be_looked_back_over() {
        let mut pane = pane();
        numbered(&mut pane, 0..30);
        assert_eq!(pane.footer(true), Footer::Script);
        look_back(&mut pane);
        assert_eq!(pane.footer(true), Footer::Scroll);
        press(&mut pane, KeyCode::Home);
        assert_eq!(top(&mut pane), "line 0");
    }

    /// Mashing `Esc` is the ordinary idiom in vim, less and htop, and a detach
    /// closes the session. So the hatch is off there — and `Esc` is not
    /// delayed either, which is where the delay would be most felt.
    #[test]
    fn the_escape_hatch_is_off_on_the_alternate_screen() {
        let mut pane = pane();
        pane.feed(b"\x1b[?1049h");
        assert!(pane.alt_screen());

        let now = Instant::now();
        assert_eq!(sent(pane.handle_key(key(KeyCode::Esc), now)), Some(vec![0x1b]), "sent at once, not held");
        assert_eq!(sent(pane.handle_key(key(KeyCode::Esc), now + Duration::from_millis(50))), Some(vec![0x1b]));

        // The documented detach still works from inside a full-screen program.
        pane.handle_key(ctrl('b'), now);
        assert!(is_detach(pane.handle_key(key(KeyCode::Char('d')), now)));
    }

    /// The reason `vt_input::encode` takes DECCKM as a parameter: the pane
    /// reads it off the live screen, so a program that turned it on gets the
    /// sequences it is waiting for.
    #[test]
    fn the_arrows_follow_what_the_remote_asked_for() {
        let mut pane = pane();
        let now = Instant::now();
        assert_eq!(sent(pane.handle_key(key(KeyCode::Up), now)), Some(b"\x1b[A".to_vec()));
        pane.feed(b"\x1b[?1h");
        assert_eq!(sent(pane.handle_key(key(KeyCode::Up), now)), Some(b"\x1bOA".to_vec()));
    }

    #[test]
    fn a_frame_with_no_room_for_a_shell_reports_none() {
        assert!(viewport(Rect { x: 0, y: 0, width: 100, height: 30 }, &EN).is_some());
        assert!(viewport(Rect { x: 0, y: 0, width: 18, height: 30 }, &EN).is_none(), "too narrow");
        assert!(viewport(Rect { x: 0, y: 0, width: 100, height: 5 }, &EN).is_none(), "too short");
    }

    /// The test that stops the two arithmetics drifting. `viewport` sizes the
    /// remote PTY and `render` draws the result; if they disagree the remote
    /// wraps its own output somewhere the user cannot see or correct.
    #[test]
    fn the_reported_viewport_is_what_render_actually_draws_into() {
        let (width, height) = (80u16, 24u16);
        let area = Rect { x: 0, y: 0, width, height };
        let strings = &EN;
        let (cols, rows) = viewport(area, strings).expect("80x24 has room");

        let mut pane = SessionPaneState::new("web-1".into(), cols, rows);
        // Exactly as wide as the pane says it is, on its last row: one column
        // more and the parser would have wrapped it onto a row that does not
        // exist.
        for _ in 0..rows.saturating_sub(1) {
            pane.feed(b"\r\n");
        }
        pane.feed(&vec![b'#'; cols as usize]);

        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        terminal
            // The same call the app makes, so the body rect `render` draws the
            // panel into is the one `viewport` measured the inside of.
            .draw(|frame| pane.render_screen(frame, area, Footer::Shell, strings))
            .expect("render");

        let buffer = terminal.backend().buffer();
        let full_rows = (0..height).filter(|y| (0..width).filter(|x| buffer[(*x, *y)].symbol() == "#").count() == cols as usize).count();
        assert_eq!(full_rows, 1, "the row fits on exactly one line of the pane");
    }

    /// The header names the screen, as it does everywhere else — not the
    /// border's prefix with nothing after it.
    #[test]
    fn the_header_names_the_screen_rather_than_a_dangling_prefix() {
        let width = 100u16;
        let mut pane = SessionPaneState::new("web-1".into(), 40, 10);
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).expect("test backend");
        terminal.draw(|frame| pane.render_screen(frame, frame.area(), Footer::Shell, &EN)).expect("render");

        let buffer = terminal.backend().buffer();
        let header: String = (0..width).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(header.trim_end().ends_with(EN.session_pane_screen), "{header:?}");
        assert!(!header.contains(EN.session_pane_title_prefix.trim()), "{header:?}");
    }

    #[test]
    fn the_pane_draws_the_remote_output_and_names_the_server() {
        let mut pane = SessionPaneState::new("web-1".into(), 56, 16);
        pane.feed(b"hello");
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).expect("test backend");
        terminal.draw(|frame| pane.render(frame, frame.area(), &EN)).expect("render");
        let rendered: String = terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(rendered.contains("hello"));
        assert!(rendered.contains("web-1"));
    }

    /// The pane's interior, row by row as drawn.
    fn drawn(pane: &mut SessionPaneState, cols: u16, rows: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(cols + 4, rows + 2)).expect("test backend");
        let mut inner = Rect::default();
        terminal
            .draw(|frame| {
                inner = widgets::panel("").inner(frame.area());
                pane.render(frame, frame.area(), &EN);
            })
            .expect("render");
        let buffer = terminal.backend().buffer();
        (inner.top()..inner.bottom())
            .map(|y| (inner.left()..inner.right()).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_string())
            .collect()
    }

    /// Narrowing rewraps what is already on the grid, and widening puts it back
    /// together (#55). With the `vt100` backend the first resize cut the line
    /// at column 36 and the second could not undo it.
    #[test]
    fn a_resize_rewraps_what_is_already_on_the_grid() {
        const BANNER: &str = "Welcome to Ubuntu 24.04.4 LTS (GNU/Linux 6.8.0-generic x86_64)";
        let mut pane = SessionPaneState::new("web-1".into(), 70, 10);
        pane.feed(BANNER.as_bytes());
        pane.feed(b"\x1b[?25l");

        pane.resize(36, 10);
        assert_eq!(drawn(&mut pane, 36, 10)[..2], [&BANNER[..36], &BANNER[36..]], "the tail moved to the next row");

        pane.resize(70, 10);
        let rows = drawn(&mut pane, 70, 10);
        assert_eq!(rows[..2], [BANNER, ""], "and back onto one");
    }

    fn snapshot() -> SystemInfo {
        SystemInfo {
            cpu_model: None,
            cpu_cores: None,
            mem_total_bytes: Some(16 * 1_073_741_824),
            mem_used_bytes: Some(4 * 1_073_741_824),
            disk_total_bytes: Some(500 * 1_073_741_824),
            disk_used_bytes: Some(100 * 1_073_741_824),
            gpu_model: None,
            gpus: Vec::new(),
            fetched_at_unix: 0,
        }
    }

    /// The visible half of #49: with a session open the figures are on the
    /// pane's own border and they move.
    #[test]
    fn the_title_carries_the_live_figures_once_the_probe_has_answered() {
        let mut pane = SessionPaneState::new("web-1".into(), 76, 10);
        // Before the probe there is a numerator without a denominator, so
        // there is nothing worth saying.
        assert_eq!(pane.usage_title(&EN), "Session: web-1");

        pane.set_totals(&snapshot());
        assert!(pane.usage_title(&EN).contains("RAM: 4.0/16.0 GiB"));

        pane.set_usage(Usage { mem_used_bytes: Some(9 * 1_073_741_824), disk_used_bytes: None });
        let title = pane.usage_title(&EN);
        assert!(title.contains("RAM: 9.0/16.0 GiB"), "the poll moved it: {title}");
        assert!(title.contains("Disk: 100.0/500.0 GiB"), "and left what the poll did not answer: {title}");
    }

    /// The probe is started first and can still answer second — it has ten
    /// seconds to the poll's five. What it carries is then the older reading,
    /// and it must not step the title backwards.
    #[test]
    fn a_slow_probe_never_overwrites_a_newer_poll() {
        let mut pane = SessionPaneState::new("web-1".into(), 76, 10);
        pane.set_usage(Usage { mem_used_bytes: Some(9 * 1_073_741_824), disk_used_bytes: None });
        pane.set_totals(&snapshot());

        let title = pane.usage_title(&EN);
        assert!(title.contains("RAM: 9.0/16.0 GiB"), "the poll's reading stands: {title}");
        // Disk had no poll behind it, so the probe's own figure is the newest
        // thing anyone knows and it fills in.
        assert!(title.contains("Disk: 100.0/500.0 GiB"), "{title}");
    }

    /// On the title and never the footer. `viewport` measures the footer's
    /// wrapped rows, so a live figure there would resize the remote PTY the
    /// moment the first reading landed.
    #[test]
    fn a_live_reading_never_resizes_the_pane() {
        let area = Rect::new(0, 0, 80, 24);
        let before = viewport(area, &EN);
        let mut pane = SessionPaneState::new("web-1".into(), 76, 10);
        pane.set_totals(&snapshot());
        pane.set_usage(Usage { mem_used_bytes: Some(9 * 1_073_741_824), disk_used_bytes: Some(1) });
        assert_eq!(viewport(area, &EN), before);
    }

    /// The app's own lines have to arrive as a terminal expects them: a bare
    /// line feed moves down without returning to column zero and stair-steps.
    #[test]
    fn an_app_line_returns_to_the_first_column() {
        let mut pane = pane();
        pane.feed_line("-L 8080 -> localhost:80");
        pane.feed_line("second");
        let contents = pane.emulator.contents();
        assert!(contents.starts_with("-L 8080 -> localhost:80\nsecond"), "got {contents:?}");
    }
}
