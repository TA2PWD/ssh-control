use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use tokio::io::AsyncWriteExt;
use tokio::io::unix::AsyncFd;
use tokio::signal::unix::{Signal, SignalKind, signal};

use super::InputEvent;
use crate::error::{AppError, Result};

/// Puts stdin into non-blocking mode for the life of the bridge, restoring the
/// original flags on the way out — including on an error path, hence `Drop`.
///
/// This is what makes it safe to read stdin here at all. `tokio::io::stdin()`
/// does its reads on a blocking thread and **a blocking read cannot be
/// cancelled**: when the remote shell exits, the bridge stops while a read is
/// still parked in `read(0, …)`, and that orphaned thread outlives the session.
/// With `O_NONBLOCK` plus `AsyncFd` no read is ever parked, so nothing survives
/// the session to eat what is typed next.
struct NonBlockingStdin {
    original: OFlags,
}

impl NonBlockingStdin {
    fn enable() -> Result<Self> {
        let stdin = std::io::stdin();
        let original = fcntl_getfl(stdin.as_fd()).map_err(|e| AppError::Io(e.into()))?;
        fcntl_setfl(stdin.as_fd(), original | OFlags::NONBLOCK).map_err(|e| AppError::Io(e.into()))?;
        Ok(Self { original })
    }
}

impl Drop for NonBlockingStdin {
    fn drop(&mut self) {
        // Best-effort: the flags belong to the open file description, which is
        // shared with whatever launched us, so leaving stdin non-blocking would
        // follow the user back out to their shell.
        let _ = fcntl_setfl(std::io::stdin().as_fd(), self.original);
    }
}

pub struct Input {
    stdin: AsyncFd<OwnedFd>,
    resize: Signal,
    /// Once local stdin hits EOF it stays at EOF, returning 0 bytes instantly
    /// forever. Not reading it again keeps the bridge from spinning on it while
    /// the remote shell drains.
    open: bool,
    _mode: NonBlockingStdin,
}

impl Input {
    pub fn open() -> Result<Self> {
        let mode = NonBlockingStdin::enable()?;
        // A dup of fd 0, so dropping the `AsyncFd` deregisters it from the
        // reactor without closing the real stdin the TUI goes back to using.
        let stdin = std::io::stdin().as_fd().try_clone_to_owned().map_err(AppError::Io)?;
        Ok(Self {
            stdin: AsyncFd::new(stdin).map_err(AppError::Io)?,
            resize: signal(SignalKind::window_change()).map_err(AppError::Io)?,
            open: true,
            _mode: mode,
        })
    }

    /// Safe to drop half way: nothing is awaited once bytes have been read.
    pub async fn next(&mut self) -> Result<InputEvent> {
        let mut buf = [0u8; 4096];
        loop {
            tokio::select! {
                readable = self.stdin.readable(), if self.open => {
                    let mut guard = readable.map_err(AppError::Io)?;
                    // `Err` here is `WouldBlock`: the readiness was spurious and
                    // the guard has already cleared it, so just go round again.
                    let Ok(read) = guard.try_io(|fd| rustix::io::read(fd.get_ref(), &mut buf).map_err(std::io::Error::from)) else {
                        continue;
                    };
                    let n = read.map_err(AppError::Io)?;
                    if n == 0 {
                        self.open = false;
                        return Ok(InputEvent::Eof);
                    }
                    return Ok(InputEvent::Data(buf[..n].to_vec()));
                }
                _ = self.resize.recv() => return Ok(InputEvent::Resized),
            }
        }
    }
}

/// Never routed through `String`/UTF-8 conversion, so box-drawing/ANSI-heavy
/// output from tools like vim/htop isn't corrupted.
pub struct Output {
    stdout: tokio::io::Stdout,
}

impl Output {
    pub fn new() -> Self {
        Self { stdout: tokio::io::stdout() }
    }

    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.stdout.write_all(bytes).await.map_err(AppError::Io)?;
        self.stdout.flush().await.map_err(AppError::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flags belong to the open file description, which outlives this
    /// process — leaving stdin non-blocking would follow the user out to their
    /// shell, so the `Drop` restore is not optional.
    #[test]
    fn stdin_flags_are_restored_on_drop() {
        let before = fcntl_getfl(std::io::stdin().as_fd()).expect("stdin should accept fcntl");
        {
            let _guard = NonBlockingStdin::enable().expect("enabling non-blocking stdin should work");
            let during = fcntl_getfl(std::io::stdin().as_fd()).unwrap();
            assert!(during.contains(OFlags::NONBLOCK));
        }
        assert_eq!(fcntl_getfl(std::io::stdin().as_fd()).unwrap(), before);
    }
}
