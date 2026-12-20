use std::io::{self, Stdout};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::MoveTo;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, supports_keyboard_enhancement};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::error::{AppError, Result};

pub type Tui = Terminal<CrosstermBackend<Stdout>>;

/// Owns the terminal for the whole process lifetime. Raw mode is enabled once at
/// startup and never toggled off until final teardown (also on `Drop`/panic) — this
/// keeps Ctrl+C passthrough to the remote shell working correctly during SSH
/// sessions, since toggling raw mode on/off around each session would be a race.
pub struct TerminalGuard {
    pub terminal: Tui,
    undo: Arc<Undo>,
    /// Whether the terminal answered that it can report keys unambiguously.
    can_enhance_keys: bool,
}

/// What a teardown has to put back.
///
/// Shared rather than fields of the guard because `Drop` is not the only
/// teardown: the fatal-signal handler and the panic hook read the same
/// answers, while the guard is still alive.
#[derive(Default)]
struct Undo {
    /// Set the first time `suspend` hands the primary buffer over, and never
    /// cleared. It answers "does the primary screen still hold a remote
    /// session's tail?", which is the only reason `Drop` clears it — a run that
    /// never connected must leave the user's own shell exactly where it was.
    primary_dirty: AtomicBool,
    /// Whether the keyboard flags are pushed right now.
    keys_enhanced: AtomicBool,
}

impl Undo {
    /// Pops the keyboard flags if they are pushed. Must come before the
    /// alternate screen is left: each screen has a stack of its own.
    fn plain_keys(&self) -> io::Result<()> {
        if self.keys_enhanced.swap(false, Ordering::SeqCst) {
            execute!(io::stdout(), PopKeyboardEnhancementFlags)?;
        }
        Ok(())
    }
}

impl TerminalGuard {
    pub fn init() -> Result<Self> {
        let terminal = ratatui::try_init()?;
        let undo = Arc::new(Undo::default());
        // In front of the hook `try_init` has just installed, which leaves the
        // alternate screen and then prints the panic.
        let hook = std::panic::take_hook();
        let on_panic = Arc::clone(&undo);
        std::panic::set_hook(Box::new(move |info| {
            let _ = on_panic.plain_keys();
            hook(info);
        }));
        let can_enhance_keys = supports_keyboard_enhancement().unwrap_or(false);
        let guard = Self { terminal, undo, can_enhance_keys };
        guard.enhance_keys()?;
        Ok(guard)
    }

    /// Asks the terminal to tell `Ctrl+Enter` from `Enter` (#38), where it can.
    ///
    /// Only the disambiguating flag of the kitty protocol: key releases are a
    /// separate one, and nothing here has a use for them.
    pub fn enhance_keys(&self) -> Result<()> {
        if self.can_enhance_keys {
            // Noted first, so that a signal between the two lines pops once
            // too often, which is harmless, rather than not at all.
            self.undo.keys_enhanced.store(true, Ordering::SeqCst);
            execute!(io::stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
        }
        Ok(())
    }

    /// Back to the keys every terminal sends, for as long as a remote shell is
    /// the one reading them.
    pub fn plain_keys(&self) -> Result<()> {
        self.undo.plain_keys().map_err(AppError::Io)
    }

    /// Routes what ends the process from outside into the same teardown `Drop`
    /// performs, then dies of it, so the exit status still says what happened.
    ///
    /// All of it is fatal by default, so the process dies without unwinding: no
    /// `Drop`, no atexit, and the terminal is left on the alternate screen in
    /// raw mode — `kill`, a closed window, a logout or a `systemctl stop` all
    /// left the user blind-typing `stty sane` (#63). Terminal modes live on the
    /// tty, or the console, and outlive the process that set them, so nothing
    /// else cleans this up.
    ///
    /// On unix that is `SIGTERM` and `SIGHUP`, re-raised afterwards. On Windows
    /// it is the console control events: `Ctrl+Break`, a closed console, and
    /// the end of the login session. `Ctrl+C` is neither: in raw mode it is a
    /// key on both.
    ///
    /// The panic path is separate: the hooks installed by `init` restore the
    /// terminal before the message is printed.
    ///
    /// Must be called from inside the runtime — registration goes through
    /// tokio's signal driver.
    #[cfg(unix)]
    pub fn restore_on_fatal_signal(&self) -> Result<()> {
        use tokio::signal::unix::{SignalKind, signal};

        let mut term = signal(SignalKind::terminate()).map_err(AppError::Io)?;
        let mut hup = signal(SignalKind::hangup()).map_err(AppError::Io)?;
        let undo = Arc::clone(&self.undo);
        tokio::spawn(async move {
            let signum = tokio::select! {
                _ = term.recv() => libc::SIGTERM,
                _ = hup.recv() => libc::SIGHUP,
            };
            // Deliberately the same restore a suspended terminal gets: the
            // child owns the screen during a PTY session, but raw mode is this
            // process's doing and dies with it either way.
            restore(&undo);
            // SAFETY: `signal` and `raise` are the two calls this needs and
            // both are async-signal-safe. Putting the default disposition back
            // is what makes the re-raise fatal rather than a second trip
            // through tokio's handler, and by here the terminal is already
            // restored, so there is nothing left to unwind for.
            unsafe {
                libc::signal(signum, libc::SIG_DFL);
                libc::raise(signum);
            }
        });
        Ok(())
    }

    /// See the unix version for the why.
    ///
    /// The system gives a process about five seconds after a close and less
    /// after a logoff, which is plenty for a few escape sequences. It is not
    /// enough to count on for a vault save, so none may be started from here.
    #[cfg(windows)]
    pub fn restore_on_fatal_signal(&self) -> Result<()> {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};

        /// `STATUS_CONTROL_C_EXIT`: what the default handler exits with. There
        /// is no event to raise again, so the status is all there is to keep.
        const CONTROL_EVENT_EXIT: u32 = 0xC000_013A;

        let mut on_break = ctrl_break().map_err(AppError::Io)?;
        let mut on_close = ctrl_close().map_err(AppError::Io)?;
        let mut on_logoff = ctrl_logoff().map_err(AppError::Io)?;
        let mut on_shutdown = ctrl_shutdown().map_err(AppError::Io)?;
        let undo = Arc::clone(&self.undo);
        tokio::spawn(async move {
            tokio::select! {
                _ = on_break.recv() => {}
                _ = on_close.recv() => {}
                _ = on_logoff.recv() => {}
                _ = on_shutdown.recv() => {}
            }
            // First, because it puts back the modes a full-screen session
            // found, and those are the raw ones `restore` then undoes.
            crate::ssh::pty_bridge::restore_console();
            restore(&undo);
            std::process::exit(CONTROL_EVENT_EXIT as i32);
        });
        Ok(())
    }

    /// Leave the alternate screen so a real interactive SSH session can take over
    /// the primary screen buffer, exactly like a normal `ssh` invocation would.
    ///
    /// The primary buffer still holds whatever was on screen before the app
    /// started — the user's own shell — so it is wiped and the cursor homed
    /// before handing over. `ClearType::All` only erases the visible screen;
    /// the terminal's scrollback is deliberately left alone (`Purge` would
    /// throw away history the app never owned).
    pub fn suspend(&mut self) -> Result<()> {
        self.plain_keys()?;
        execute!(io::stdout(), LeaveAlternateScreen, Clear(ClearType::All), MoveTo(0, 0))?;
        self.undo.primary_dirty.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Re-enter the alternate screen after an SSH session ends and force a full
    /// redraw, since the remote shell may have left arbitrary content on the
    /// primary screen buffer.
    pub fn resume(&mut self) -> Result<()> {
        execute!(io::stdout(), EnterAlternateScreen)?;
        self.enhance_keys()?;
        self.terminal.clear()?;
        Ok(())
    }
}

impl Drop for TerminalGuard {
    /// `restore()` leaves the alternate screen, which uncovers the primary
    /// buffer — and after an SSH session that buffer holds the tail of the
    /// remote shell, with the user's own screen long gone. The clear therefore
    /// comes *after* `restore()`, never before, or it would wipe the alternate
    /// screen instead. `ClearType::All` again: the session stays reachable in
    /// scrollback, which is where the output of a `run_on_connect` script is.
    ///
    /// Skipped while unwinding. `ratatui::try_init` installs a panic hook that
    /// restores and *then* runs the previous hook, so by the time this drop
    /// runs the panic message is already printed on the primary buffer — the
    /// one thing clearing must not erase.
    ///
    /// Untested by design: this needs a real tty, and `suspend` writes escape
    /// codes to the stdout the test harness is printing to.
    fn drop(&mut self) {
        if std::thread::panicking() {
            ratatui::restore();
            return;
        }
        restore(&self.undo);
    }
}

/// Leaves the alternate screen and, if a session was ever handed the primary
/// buffer, clears what it left there.
///
/// Free rather than a method because the signal handler has no guard to call
/// it on — and it is one function so the two teardowns cannot come to differ
/// about what restoring means. The order is load-bearing: `ratatui::restore()`
/// is what leaves the alternate screen, so clearing before it would wipe the
/// alternate buffer and leave the primary one untouched, the exact opposite of
/// the fix.
fn restore(undo: &Undo) {
    let _ = undo.plain_keys();
    ratatui::restore();
    if undo.primary_dirty.load(Ordering::SeqCst) {
        let _ = execute!(io::stdout(), Clear(ClearType::All), MoveTo(0, 0));
    }
}

/// Waits for the next terminal event and returns it if it is a key press.
///
/// The only reader of events in the crate, so that no screen has to remember
/// that a terminal may report releases as well.
pub fn read_key() -> Result<Option<KeyEvent>> {
    Ok(match event::read().map_err(AppError::Io)? {
        Event::Key(key) if key.kind == KeyEventKind::Press => Some(familiar(without_altgr(key))),
        _ => None,
    })
}

/// Takes `Ctrl` and `Alt` off a character that was typed with `AltGr`.
///
/// Windows reports `AltGr` as the two of them held together. On a Turkish
/// keyboard `[` takes `AltGr`, and a `Ctrl+[` is `Esc`, so a password with a
/// bracket in it closed the form. A pasted `i` comes the same way there, and a
/// `Ctrl+I` is `Tab`.
///
/// `Ctrl+Alt` with a letter is also something to press on purpose, in a session
/// pane, so for those the keyboard layout is asked which of the two it was.
fn without_altgr(mut key: KeyEvent) -> KeyEvent {
    let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if cfg!(windows)
        && let KeyCode::Char(c) = key.code
        && key.modifiers.contains(both)
        && (!c.is_ascii_alphabetic() || takes_altgr(c))
    {
        key.modifiers.remove(both);
    }
    key
}

#[cfg(not(windows))]
fn takes_altgr(_c: char) -> bool {
    false
}

/// Whether the keyboard layout types this character with `AltGr`.
#[cfg(windows)]
fn takes_altgr(c: char) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;

    /// `Ctrl` and `Alt`, in the high byte, which is all ones for a character
    /// that is not on the layout at all.
    const CTRL_ALT: u8 = 2 | 4;

    let mut units = [0; 2];
    let [unit] = *c.encode_utf16(&mut units) else {
        return true;
    };
    // SAFETY: takes a number and returns one.
    let [_, shift] = unsafe { VkKeyScanW(unit) }.to_le_bytes();
    shift & CTRL_ALT == CTRL_ALT
}

/// Undoes what `enhance_keys` changes about keys that worked without it.
///
/// `Ctrl+[`, `Ctrl+I` and `Ctrl+M` have always been `Esc`, `Tab` and `Enter`.
/// And a terminal used to turn `Ctrl` with a Cyrillic letter into the control
/// code of the key it is on; now it names the letter, which would make
/// `Ctrl+S` type `ы` into a form instead of saving it. Russian is the one
/// language of the app that is not written on a Latin layout.
fn familiar(mut key: KeyEvent) -> KeyEvent {
    const CYRILLIC: &str = "йцукенгшщзхъфывапролджэячсмитьбю";
    const LATIN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.";

    if let KeyCode::Char(c) = key.code
        && key.modifiers.contains(KeyModifiers::CONTROL)
    {
        let on_key = CYRILLIC.chars().zip(LATIN.chars()).find(|(cyrillic, _)| *cyrillic == c);
        let c = on_key.map_or(c, |(_, latin)| latin);
        key.code = match c {
            '[' => KeyCode::Esc,
            'i' => KeyCode::Tab,
            'm' => KeyCode::Enter,
            c => KeyCode::Char(c),
        };
        if !matches!(key.code, KeyCode::Char(_)) {
            key.modifiers.remove(KeyModifiers::CONTROL);
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl(c: char) -> (KeyCode, KeyModifiers) {
        let key = familiar(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
        (key.code, key.modifiers)
    }

    #[test]
    fn the_control_codes_that_are_keys_stay_those_keys() {
        assert_eq!(ctrl('['), (KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(ctrl('i'), (KeyCode::Tab, KeyModifiers::NONE));
        // Not a `Ctrl+Enter`, which would save a form.
        assert_eq!(ctrl('m'), (KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(ctrl('s'), (KeyCode::Char('s'), KeyModifiers::CONTROL));
    }

    #[test]
    fn a_shortcut_works_on_a_russian_layout() {
        assert_eq!(ctrl('ы'), (KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(ctrl('с'), (KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(ctrl('ь'), (KeyCode::Enter, KeyModifiers::NONE));
    }

    /// As Windows reports them, next to a `Ctrl` that is one.
    #[cfg(windows)]
    #[test]
    fn a_character_typed_with_altgr_is_text() {
        let press = |c, modifiers| {
            let key = familiar(without_altgr(KeyEvent::new(KeyCode::Char(c), modifiers)));
            (key.code, key.modifiers)
        };
        for c in ['[', '@', '{', '\\', '€', 'ą'] {
            assert_eq!(press(c, KeyModifiers::CONTROL | KeyModifiers::ALT), (KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(press('[', KeyModifiers::CONTROL), (KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(press('b', KeyModifiers::ALT), (KeyCode::Char('b'), KeyModifiers::ALT));
    }

    /// Text is text, and the key this was all for arrives as it is.
    #[test]
    fn nothing_else_is_touched() {
        for key in [
            KeyEvent::new(KeyCode::Char('ы'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
        ] {
            assert_eq!(familiar(key), key);
        }
    }
}
