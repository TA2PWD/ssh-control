use russh::ChannelMsg;
use russh::client;

use super::client::Handler;
use crate::error::Result;

#[cfg(unix)]
#[path = "pty_bridge/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "pty_bridge/windows.rs"]
mod platform;

#[cfg(windows)]
pub(crate) use platform::restore_console;
use platform::{Input, Output};

/// What the local terminal has to say to the remote one.
enum InputEvent {
    Data(Vec<u8>),
    /// The window may have a new size; `crossterm::terminal::size` knows it.
    Resized,
    /// There will be no more data, though the window can still change. Only
    /// unix has this: stdin can be a pipe that ends, a console cannot.
    #[cfg_attr(windows, allow(dead_code))]
    Eof,
}

/// Opens a PTY + shell on `handle` and bridges it with the local terminal's
/// stdin/stdout until the remote shell exits. Byte-for-byte passthrough only —
/// keys are never parsed and put back together, so interactive programs see
/// what they would see under a plain `ssh`. Ctrl+C is not intercepted: raw mode
/// already stops it from being a signal, so it arrives as a plain `0x03` byte
/// and is forwarded to the remote shell like any real ssh client would.
///
/// The two ends of the local terminal are the platform's: `Input` and `Output`
/// in `unix.rs` and `windows.rs`. What both promise is that **no read of the
/// terminal outlives `Input`**. One that did would steal the next thing
/// written to it — including the terminal's reply to the `ESC[6n`
/// cursor-position query that `Terminal::clear` issues from
/// `TerminalGuard::resume`, which times out and takes the whole app down.
///
/// Takes `&Handle` rather than `&mut`: opening a channel needs no exclusive
/// access, and `App::connect_flow` runs the sysinfo probe on the same handle
/// concurrently with this, so the shell is not held behind it.
pub async fn run_interactive(handle: &client::Handle<Handler>) -> Result<()> {
    let mut channel = handle.channel_open_session().await?;

    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into());

    channel
        .request_pty(false, &term, cols as u32, rows as u32, 0, 0, &[])
        .await?;
    channel.request_shell(false).await?;

    let mut input = Input::open()?;
    let mut output = Output::new();

    loop {
        tokio::select! {
            event = input.next() => match event? {
                InputEvent::Data(bytes) => channel.data(&bytes[..]).await?,
                InputEvent::Eof => channel.eof().await?,
                InputEvent::Resized => {
                    if let Ok((cols, rows)) = crossterm::terminal::size() {
                        let _ = channel.window_change(cols as u32, rows as u32, 0, 0).await;
                    }
                }
            },
            msg = channel.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) => output.write(&data).await?,
                    Some(ChannelMsg::ExtendedData { data, .. }) => output.write(&data).await?,
                    Some(ChannelMsg::ExitStatus { .. }) | Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    Ok(())
}
