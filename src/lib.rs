//! ssh-control runs on unix and on Windows.
//!
//! Where the two differ, the difference is kept where it is felt rather than
//! behind a layer of its own: the full-screen session (`ssh::pty_bridge`), the
//! teardown on a fatal signal (`terminal`), reaching an ssh agent
//! (`ssh::session`), what protects the vault file (`config::store`), the
//! credential store entry (`config::device`), and local paths
//! (`ssh::transfer`, `tui::file_browser`, `ssh_config`).
#[cfg(not(any(unix, windows)))]
compile_error!("ssh-control builds on unix (Linux, macOS, BSD) and on Windows.");

pub mod app;
pub mod cli;
pub mod config;
pub mod crypto;
pub mod error;
pub mod i18n;
pub mod session;
pub mod ssh;
pub mod ssh_config;
pub mod terminal;
pub mod totp;
pub mod tui;
