use std::io::{Error, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Interval, MissedTickBehavior};
use windows_sys::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetNumberOfConsoleInputEvents, GetStdHandle, INPUT_RECORD,
    KEY_EVENT, KEY_EVENT_RECORD, LEFT_CTRL_PRESSED, RIGHT_CTRL_PRESSED, ReadConsoleInputW, STD_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::InputEvent;
use crate::error::{AppError, Result};

/// How long the reader waits for a key before it looks at its stop flag, and
/// so the most a session can take to end because of it.
const READ_WAIT_MS: u32 = 50;

/// How often the window's size is looked at.
const SIZE_INTERVAL: Duration = Duration::from_millis(100);

/// The modes the console had before the bridge, while there is a bridge.
///
/// A static, because `Ctrl+Break` ends the process without dropping anything,
/// and a console left in VT input mode sends escape sequences to the next
/// program that asks it for arrow keys.
static FOUND_MODES: Mutex<Option<Modes>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct Modes {
    input: CONSOLE_MODE,
    /// `None` when stdout is not a console.
    output: Option<CONSOLE_MODE>,
}

/// Puts the console back into the modes a running bridge found it in. Does
/// nothing when there is none.
pub fn restore_console() {
    // Poisoned or not, the modes in there are the right ones.
    let found = FOUND_MODES.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(found) = found {
        let _ = set_mode(STD_INPUT_HANDLE, found.input);
        if let Some(output) = found.output {
            let _ = set_mode(STD_OUTPUT_HANDLE, output);
        }
    }
}

/// Has the console speak the language of a unix terminal, in both directions,
/// for as long as it lives.
///
/// On the way in, `ENABLE_VIRTUAL_TERMINAL_INPUT` turns the arrows, `F1` and
/// the rest into the escape sequences a remote program expects. On the way
/// out, `DISABLE_NEWLINE_AUTO_RETURN` keeps a line feed from also going back to
/// the first column: the remote's own terminal driver has already decided that.
struct VtConsole;

impl VtConsole {
    fn enable() -> Result<Self> {
        let input = mode(STD_INPUT_HANDLE).map_err(AppError::Io)?;
        let output = mode(STD_OUTPUT_HANDLE).ok();
        *FOUND_MODES.lock().unwrap_or_else(|e| e.into_inner()) = Some(Modes { input, output });

        // Built before anything is changed, so that a failure below undoes the
        // change above it.
        let console = Self;
        set_mode(STD_INPUT_HANDLE, input | ENABLE_VIRTUAL_TERMINAL_INPUT).map_err(AppError::Io)?;
        if let Some(output) = output {
            let vt = ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN;
            set_mode(STD_OUTPUT_HANDLE, output | vt).map_err(AppError::Io)?;
        }
        Ok(console)
    }
}

impl Drop for VtConsole {
    fn drop(&mut self) {
        restore_console();
    }
}

fn mode(which: STD_HANDLE) -> std::io::Result<CONSOLE_MODE> {
    let mut mode = 0;
    // SAFETY: `mode` outlives the call, and a handle that is not a console's is
    // an error rather than undefined.
    check(unsafe { GetConsoleMode(GetStdHandle(which), &mut mode) })?;
    Ok(mode)
}

fn set_mode(which: STD_HANDLE, mode: CONSOLE_MODE) -> std::io::Result<()> {
    // SAFETY: as in `mode`.
    check(unsafe { SetConsoleMode(GetStdHandle(which), mode) })
}

fn check(succeeded: i32) -> std::io::Result<()> {
    if succeeded == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// The console's input, read on a thread of its own.
///
/// A console handle cannot be given to tokio, and a plain blocking read cannot
/// be cancelled. So the thread only ever takes records that are already there
/// and waits for them with a timeout: it is never parked in a read, and
/// dropping this joins it before anything else can want a key.
pub struct Input {
    bytes: UnboundedReceiver<std::io::Result<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    /// The console can also report a resize as an input record, but Windows
    /// Terminal does not do it reliably, so the size is compared instead.
    size_tick: Interval,
    size: Option<(u16, u16)>,
    _console: VtConsole,
}

impl Input {
    pub fn open() -> Result<Self> {
        let console = VtConsole::enable()?;
        let (tx, bytes) = unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = std::thread::Builder::new()
            .name("console input".into())
            .spawn({
                let stop = Arc::clone(&stop);
                move || read_console(&stop, &tx)
            })
            .map_err(AppError::Io)?;

        let mut size_tick = tokio::time::interval(SIZE_INTERVAL);
        size_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Ok(Self {
            bytes,
            stop,
            reader: Some(reader),
            size_tick,
            size: crossterm::terminal::size().ok(),
            _console: console,
        })
    }

    /// Safe to drop half way: both of the things it waits for are.
    pub async fn next(&mut self) -> Result<InputEvent> {
        loop {
            tokio::select! {
                read = self.bytes.recv() => {
                    return match read {
                        Some(Ok(bytes)) => Ok(InputEvent::Data(bytes)),
                        Some(Err(e)) => Err(AppError::Io(e)),
                        // Only after an error, or a panic on the thread.
                        None => Err(AppError::Io(Error::other("the console can no longer be read"))),
                    };
                }
                _ = self.size_tick.tick() => {
                    let size = crossterm::terminal::size().ok();
                    if size.is_some() && size != self.size {
                        self.size = size;
                        return Ok(InputEvent::Resized);
                    }
                }
            }
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn read_console(stop: &AtomicBool, tx: &UnboundedSender<std::io::Result<Vec<u8>>>) {
    // SAFETY: no arguments to get wrong; the handle belongs to the process and
    // is not closed here.
    let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut keys = KeyBytes::default();

    while !stop.load(Ordering::SeqCst) {
        let read = match wait_and_take(stdin) {
            Ok(records) => {
                let mut bytes = Vec::new();
                for record in &records {
                    if u32::from(record.EventType) == KEY_EVENT {
                        // SAFETY: the event type is what says which member of
                        // the union was written.
                        keys.push(Key::from(unsafe { &record.Event.KeyEvent }), &mut bytes);
                    }
                }
                if bytes.is_empty() {
                    continue;
                }
                Ok(bytes)
            }
            Err(e) => Err(e),
        };
        let failed = read.is_err();
        if tx.send(read).is_err() || failed {
            return;
        }
    }
}

/// The records that have arrived, waiting a moment for the first one.
fn wait_and_take(stdin: HANDLE) -> std::io::Result<Vec<INPUT_RECORD>> {
    const MOST: u32 = 512;

    // SAFETY: the buffer is as long as the count says, and the pointers outlive
    // the calls. Nothing else in the process reads the console meanwhile, so
    // the records counted are still there to be read, and the read returns.
    unsafe {
        match WaitForSingleObject(stdin, READ_WAIT_MS) {
            WAIT_OBJECT_0 => {}
            WAIT_FAILED => return Err(Error::last_os_error()),
            _ => return Ok(Vec::new()),
        }
        let mut waiting = 0;
        check(GetNumberOfConsoleInputEvents(stdin, &mut waiting))?;
        if waiting == 0 {
            return Ok(Vec::new());
        }
        let mut records = vec![INPUT_RECORD::default(); waiting.min(MOST) as usize];
        let mut read = 0;
        check(ReadConsoleInputW(stdin, records.as_mut_ptr(), records.len() as u32, &mut read))?;
        records.truncate(read as usize);
        Ok(records)
    }
}

/// The parts of a key record that say what it means as bytes.
#[derive(Clone, Copy, Default)]
struct Key {
    down: bool,
    code: u16,
    unit: u16,
    repeat: u16,
    ctrl: bool,
}

impl From<&KEY_EVENT_RECORD> for Key {
    fn from(record: &KEY_EVENT_RECORD) -> Self {
        Self {
            down: record.bKeyDown != 0,
            code: record.wVirtualKeyCode,
            // SAFETY: both members of the union are plain numbers, and the
            // record was read with the wide-character function.
            unit: unsafe { record.uChar.UnicodeChar },
            repeat: record.wRepeatCount,
            ctrl: record.dwControlKeyState & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0,
        }
    }
}

/// Turns key records into the bytes a unix terminal would have sent.
///
/// In VT input mode the console has done the translating already and sends an
/// escape sequence as one record per character. What is left is UTF-16, and
/// telling the records that stand for a character from the ones that do not.
#[derive(Default)]
struct KeyBytes {
    /// The first half of a character that takes two records.
    high: Option<u16>,
}

impl KeyBytes {
    fn push(&mut self, key: Key, out: &mut Vec<u8>) {
        const VK_MENU: u16 = 0x12;
        const VK_SPACE: u16 = 0x20;
        const VK_2: u16 = 0x32;

        // A character typed as its number on the keypad, with `Alt` held, comes
        // with the release of `Alt`. Every other release is the echo of a press.
        if !(key.down || key.code == VK_MENU) {
            return;
        }
        if key.unit == 0 {
            // `Shift` on its own has no character either, so a real NUL has to
            // be recognised: by the lack of a key, or on older versions of the
            // console by the keys that type it.
            if key.down && (key.code == 0 || (key.ctrl && matches!(key.code, VK_SPACE | VK_2))) {
                out.push(0);
            }
            return;
        }

        let units = [self.high.take().unwrap_or(0), key.unit];
        let units = if units[0] == 0 { &units[1..] } else { &units[..] };
        if units.len() == 1 && (0xD800..0xDC00).contains(&key.unit) {
            self.high = Some(key.unit);
            return;
        }
        let text: String = char::decode_utf16(units.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
        for _ in 0..key.repeat.max(1) {
            out.extend_from_slice(text.as_bytes());
        }
    }
}

/// Byte-for-byte into a file or a pipe, but a console takes text.
///
/// `std` refuses to write anything to a console that is not valid UTF-8, so a
/// remote `cat` of a binary would end the session with an error. Here it shows
/// replacement characters instead, which is what terminals do.
pub struct Output {
    stdout: tokio::io::Stdout,
    /// `None` when stdout is not a console.
    text: Option<Utf8Stream>,
}

impl Output {
    pub fn new() -> Self {
        Self {
            stdout: tokio::io::stdout(),
            text: std::io::stdout().is_terminal().then(Utf8Stream::default),
        }
    }

    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        match &mut self.text {
            Some(stream) => self.stdout.write_all(stream.decode(bytes).as_bytes()).await,
            None => self.stdout.write_all(bytes).await,
        }
        .map_err(AppError::Io)?;
        self.stdout.flush().await.map_err(AppError::Io)
    }
}

/// UTF-8 that arrives in pieces, cut wherever the network cut it.
#[derive(Default)]
struct Utf8Stream {
    /// The start of a character whose end has not arrived yet.
    partial: Vec<u8>,
}

impl Utf8Stream {
    fn decode(&mut self, bytes: &[u8]) -> String {
        let mut rest = std::mem::take(&mut self.partial);
        rest.extend_from_slice(bytes);

        let mut text = String::with_capacity(rest.len());
        let mut rest = &rest[..];
        loop {
            let error = match std::str::from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    return text;
                }
                Err(e) => e,
            };
            let (valid, after) = rest.split_at(error.valid_up_to());
            text.push_str(&String::from_utf8_lossy(valid));
            match error.error_len() {
                Some(len) => {
                    text.push(char::REPLACEMENT_CHARACTER);
                    rest = &after[len..];
                }
                None => {
                    self.partial = after.to_vec();
                    return text;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(keys: &[Key]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut decoder = KeyBytes::default();
        for key in keys {
            decoder.push(*key, &mut out);
        }
        out
    }

    /// As the console writes what it translated: no key, only a character.
    fn typed(text: &str) -> Vec<Key> {
        text.encode_utf16().map(|unit| Key { down: true, unit, repeat: 1, ..Key::default() }).collect()
    }

    #[test]
    fn what_the_console_translated_goes_out_as_it_is() {
        assert_eq!(bytes(&typed("ls\r")), b"ls\r");
        assert_eq!(bytes(&typed("\x03\x1b[A\x1b[200~")), b"\x03\x1b[A\x1b[200~");
        assert_eq!(bytes(&typed("ğы")), "ğы".as_bytes());
    }

    #[test]
    fn a_character_in_two_records_is_one_character() {
        assert_eq!(bytes(&typed("a😀b")), "a😀b".as_bytes());
        // Across two reads of the console, too: the decoder is kept between them.
        let halves = typed("😀");
        let mut decoder = KeyBytes::default();
        let mut out = Vec::new();
        decoder.push(halves[0], &mut out);
        assert!(out.is_empty());
        decoder.push(halves[1], &mut out);
        assert_eq!(out, "😀".as_bytes());
    }

    #[test]
    fn only_a_press_is_a_key() {
        let press = Key { down: true, code: 0x41, unit: u16::from(b'a'), repeat: 1, ctrl: false };
        assert_eq!(bytes(&[press, Key { down: false, ..press }]), b"a");
        assert_eq!(bytes(&[Key { repeat: 3, ..press }]), b"aaa", "a held key can arrive as one record");
    }

    #[test]
    fn a_character_from_the_keypad_arrives_with_the_release_of_alt() {
        let alt = Key { down: true, code: 0x12, unit: 0, repeat: 1, ctrl: false };
        assert_eq!(bytes(&[alt, Key { down: false, unit: 0xE9, ..alt }]), "é".as_bytes());
        assert!(bytes(&[alt, Key { down: false, ..alt }]).is_empty());
    }

    #[test]
    fn a_modifier_on_its_own_is_not_a_nul_but_ctrl_space_is() {
        let key = |code, ctrl| Key { down: true, code, unit: 0, repeat: 1, ctrl };
        assert!(bytes(&[key(0x10, false), key(0x11, true)]).is_empty());
        assert_eq!(bytes(&[key(0, false)]), b"\0");
        assert_eq!(bytes(&[key(0x20, true)]), b"\0");
    }

    #[test]
    fn text_survives_being_cut_anywhere() {
        let text = "ağ─😀\x1b[0m";
        for cut in 0..=text.len() {
            let mut stream = Utf8Stream::default();
            let (start, end) = text.as_bytes().split_at(cut);
            assert_eq!(stream.decode(start) + &stream.decode(end), text, "cut at {cut}");
        }
    }

    #[test]
    fn bytes_that_are_not_text_are_shown_and_not_an_error() {
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.decode(b"a\xFFb\xC3"), "a\u{FFFD}b");
        // The half character turns out not to have been one.
        assert_eq!(stream.decode(b"c"), "\u{FFFD}c");
    }
}
