use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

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

/// The most output that is gathered for one write to the terminal. A flood of
/// it has to leave room for the `Ctrl+C` that stops it.
const MOST_AT_ONCE: usize = 64 * 1024;

/// What `future` has to give right now, or `None` if it would have to be
/// waited for.
async fn at_once<F: Future>(future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    poll_fn(|cx| {
        Poll::Ready(match future.as_mut().poll(cx) {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        })
    })
    .await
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
    let mut arrived = Vec::new();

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
                // A flood of output comes as thousands of small messages, and
                // a write to a Windows console costs much the same however
                // little is in it. So what is already here goes out together.
                let mut next = Some(msg);
                let mut ended = false;
                while let Some(msg) = next {
                    match msg {
                        Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                            arrived.extend_from_slice(&data);
                        }
                        Some(ChannelMsg::ExitStatus { .. } | ChannelMsg::Eof | ChannelMsg::Close) | None => {
                            ended = true;
                            break;
                        }
                        _ => {}
                    }
                    next = if arrived.len() < MOST_AT_ONCE { at_once(channel.wait()).await } else { None };
                }
                if !arrived.is_empty() {
                    output.write(&arrived).await?;
                    arrived.clear();
                }
                if ended {
                    break;
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bridge asks this way after every message, so an answer that is lost
    /// is a piece of the remote's output that never reaches the screen.
    #[tokio::test]
    async fn asking_for_what_is_there_neither_waits_nor_loses_anything() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        assert_eq!(at_once(rx.recv()).await, None, "nothing has been sent yet");
        tx.send(1).await.unwrap();
        tx.send(2).await.unwrap();
        assert_eq!(at_once(rx.recv()).await, Some(Some(1)));
        assert_eq!(rx.recv().await, Some(2));
        drop(tx);
        assert_eq!(at_once(rx.recv()).await, Some(None), "the end is an answer too");
    }
}
