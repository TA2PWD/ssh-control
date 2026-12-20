# ssh-control

[![CI](https://github.com/Muhammededgn/ssh-control/actions/workflows/ci.yml/badge.svg)](https://github.com/Muhammededgn/ssh-control/actions/workflows/ci.yml)

A local, encrypted SSH connection manager with an interactive terminal UI.

Servers, credentials and per-server automation scripts live in a single
AES-256-GCM encrypted file on your own machine. Nothing is synced, uploaded, or
shared with a third party. Connecting hands the terminal to a real PTY session,
so `vim`, `htop`, `tmux` and Ctrl+C behave exactly as they would under plain
`ssh`.

## Features

- **Encrypted vault** — Argon2id-derived key, AES-256-GCM, authenticated header
- **Four security modes** — from no prompt at all to a code-only daily unlock with the password kept for when it is needed
- **Two connect modes** — a full-screen PTY passthrough (byte-for-byte, with
  window-resize forwarding) or the session drawn in a pane with the app still on
  screen; `Enter` runs the one you picked in Settings and `t` runs the other.
  The pane reflows: text already on screen is rewrapped when the window changes
- **TOFU host keys** — fingerprints are pinned on first connect and a mismatch
  refuses the connection
- **System info** — CPU / RAM / disk / GPU snapshot fetched on connect and shown
  in the server list
- **Per-server scripts** — ordered command chains with per-step conditions
  (always, on success, on failure, output contains) and per-step timeouts,
  optionally auto-run on connect
- **File browser** — two panes, local and remote, over a hand-written SFTP
  client: upload and download files or whole folders, with progress and a
  cancel key
- **Search** — `/` filters the server list by name, host or username
- **Built-in help** — `F2` (or `?` on the lists) opens a short manual on the
  page about the current screen, with a page listing that screen's keys
- **Four UI languages** — English, Turkish, Spanish, Russian

## Platform

Linux, macOS, the BSDs, and Windows 10 1809 or later. Packaging is deb, rpm,
Arch, a portable tarball and a Windows zip. Elsewhere, build it from source.

On Windows, [Windows Terminal](https://aka.ms/terminal) is the recommended place
to run it. The older console window understands the same escape sequences, but
has had less testing. See also [On Windows](#on-windows).

## Install

### Prebuilt packages

Every tagged release publishes `.deb`, `.rpm`, Arch `.pkg.tar.zst`, a plain
tarball and a Windows zip on the
[releases page](https://github.com/Muhammededgn/ssh-control/releases), alongside
a `SHA256SUMS` file. The Linux binaries are built against glibc 2.36, so they run
on Debian 12+, Ubuntu 22.04+ and Fedora 37+.

```sh
# Debian / Ubuntu
sudo dpkg -i ssh-control_0.2.0-1_amd64.deb

# Fedora / RHEL
sudo rpm -i ssh-control-0.2.0-1.x86_64.rpm

# Arch
sudo pacman -U ssh-control-0.2.0-1-x86_64.pkg.tar.zst

# Anything else
tar xzf ssh-control-0.2.0-x86_64-linux.tar.gz
sudo install -Dm755 ssh-control-0.2.0-x86_64-linux/ssh-control /usr/local/bin/ssh-control
```

### Windows

Download `ssh-control-<version>-x86_64-windows.zip` from the
[releases page](https://github.com/Muhammededgn/ssh-control/releases), unpack it
anywhere, and run `ssh-control.exe` from a terminal. There is nothing to install
and no runtime to add.

The exe is not signed, so a copy downloaded with a browser gets the "Windows
protected your PC" prompt on its first run. Check the zip against `SHA256SUMS`
from the same release before you allow it:

```powershell
$zip = "ssh-control-0.7.0-x86_64-windows.zip"
(Get-FileHash $zip).Hash -eq (Select-String $zip SHA256SUMS).Line.Split()[0]
Unblock-File $zip   # before unpacking, and only after a True above
```

### Arch, from source

```sh
cd packaging/arch && makepkg -si
```

### From source

```sh
cargo build --release
./target/release/ssh-control
```

Requires Rust 1.89 or later, and CMake and a C compiler on unix. On Windows it is
the C++ build tools of Visual Studio, and the result is
`target\release\ssh-control.exe`. CMake and
the C compiler are for `aws-lc-sys`, which `russh` depends on.

## On Windows

**ssh agent.** A server set to agent authentication uses the first of these that
answers: the named pipe in `SSH_AUTH_SOCK`, the OpenSSH Authentication Agent that
comes with Windows, then Pageant or anything that stands in for it. The one that
comes with Windows is disabled at first. From an administrator PowerShell:

```powershell
Set-Service ssh-agent -StartupType Automatic
Start-Service ssh-agent
```

and then `ssh-add` your key.

**Downloads.** A Linux server can have files that Windows cannot, such as
`a:b`, `NUL` or `notes.`, and files whose names would lead out of the directory
you are downloading to. Those are skipped and named when the transfer ends.
`README` and `readme` are one file on Windows and on most Macs, so a download
with both asks before the second replaces the first.

**Drives.** In the file browser, `Backspace` at the root of a drive lists the
drives.

**Keys.** `Ctrl+Enter` saves a form on terminals that can tell it from `Enter`;
`Ctrl+S` does on all of them.

## Usage

Run `ssh-control`. On first launch you set a master password (minimum 8
characters); afterwards it asks for that password to unlock.

Everything is configured from inside the app. It is an interactive TUI and
needs a terminal, so it says so rather than failing obscurely when piped or run
from a service manager.

| Screen | Keys |
|---|---|
| Server list | `Enter` connect · `t` connect the other way · `/` search · `a` add · `e` edit · `d` delete · `s` scripts · `f` files · `l` lock · `F1` settings · `q` quit |
| Forms | `Tab` next field · `Ctrl+S` save (`Ctrl+Enter` too, where the terminal can tell it from `Enter`) · `Esc` cancel |
| Script list | `Enter` run · `m` run on several servers · `a` add · `e` edit · `d` delete · `Esc` back |
| Step editor | `←`/`→` change condition · `Ctrl+↑`/`Ctrl+↓` reorder · `Esc` cancel |
| Run log | `↑`/`↓` `PgUp`/`PgDn` `Home` scroll · `End` follow the tail |
| File browser | `Tab` switch pane · `Enter` open · `Backspace` up · `Space` mark · `t` transfer · `r` refresh · `.` hidden files · `Esc` back |
| Session pane | `Ctrl+B` `d` detach · `Ctrl+B` `[` scroll back (`↑`/`↓` `PgUp`/`PgDn` `Home`/`End`, `Esc` or `q` to return) · `Ctrl+B` `Ctrl+B` send a literal `Ctrl+B` · `Esc` `Esc` quick detach (off inside full-screen programs like vim) · every other key goes to the remote shell |
| Settings | `←`/`→` switch tab · `Esc` back |
| Anywhere | `F2` help, and `?` on the lists and the run log |
| Help | `←`/`→` page · `↑`/`↓` `PgUp`/`PgDn` `Home`/`End` scroll · `Esc` or `q` close |

While `/` is open every key is filter text, so the single-letter shortcuts are
unavailable until `Enter` (connect, keeping the filter) or `Esc` (clear it).

### From a shell

Two subcommands, so a vault built in the TUI is reachable from an alias or a
script. With no subcommand the TUI launches exactly as before.

```sh
ssh-control list                 # the servers, never the credentials
ssh-control connect prod-web     # unlock, then straight to the shell
ssh-control --config ~/work.enc list
```

`list` prints aligned columns to a terminal and tab-separated fields when it is
piped, so `ssh-control list | cut -f2` gives `user@host:port`. `connect` matches
the name exactly, ignoring case, and refuses rather than guessing if more than
one server matches.

Both ask for whatever the vault's security mode needs — nothing at all in the
passwordless modes, otherwise a password and/or an authenticator code. The
password is read with the echo off from a terminal, or as a line from stdin
when there is no terminal, so `ssh-control list < password-file` works from
cron. `connect` still needs a terminal on stdin, because that is what it hands
to the remote shell.

Creating a vault, converting one from the old TOTP-only mode, and changing the
security mode stay in the TUI: they are multi-step and have QR codes in them.

`--config <path>` moves the whole set of files, not just the vault — the
preferences, the credential-store id and the lock are all named relative to it.

## Transferring files

`f` opens the browser: your filesystem on the left, the server on the right.
Which way a transfer goes is decided by which pane has focus — the focused side
is the source, the other side's directory is the destination — so `t` uploads
from the left and downloads from the right. `Space` marks several entries;
with nothing marked, the cursor is what moves. Folders transfer whole.

The transfer is scanned before it starts, which is where the progress figure
comes from and where existing files are found: every collision is settled up
front (overwrite, skip, or apply the answer to the rest) so nothing stops half
way to ask. `Esc` cancels, and nothing partial is left behind — files are
written under a `.part` name and renamed once complete.

Two limits worth knowing. Symlinks are listed but never followed or copied: a
directory symlink can point back up its own tree. And the client sends one
32 KiB request at a time, so throughput is bound by the round trip — fine on a
LAN, noticeably slower than `scp` across a continent.

Settings (`F1`) covers the UI language, changing the master password, and the
two-factor / TOTP modes.

## Files

Everything lives in one directory:

| Platform | Directory |
|---|---|
| Linux, BSD | `~/.config/ssh-control` |
| macOS | `~/Library/Application Support/ssh-control` |
| Windows | `%LOCALAPPDATA%\ssh-control\config` |

On unix it is created `0700` with `0600` files. On Windows nothing is set: the
directory is inside your profile and inherits its access list, which lets in
you, SYSTEM and the Administrators group. If you move the vault out of your
profile with `--config`, its new directory decides who can read it.

| File | Contents |
|---|---|
| `config.enc` | The encrypted vault: servers, credentials, scripts, TOTP secret |
| `prefs.lang` | UI language code — plain text, read before unlocking |
| `prefs.theme` | Colour preset — plain text, read before unlocking, for the same reason |
| `vault-id` | An identifier naming this vault's OS credential-store entry — plain text, not a secret |
| `config.enc.lock` | Always empty. Only one running instance may hold the vault open, and this is what they contend on |

The vault is rewritten atomically (staged in a sibling `.tmp` file, fsynced,
then renamed), so an interrupted save can never truncate or corrupt it.

**Only one instance at a time.** Every save rewrites the whole vault from the
copy that instance holds in memory, so two running at once would be
last-writer-wins — add a server in one, save in the other, and the first edit
would be gone with nothing to show for it. The second instance is refused with
an explicit message instead. The lock is taken the first time a vault is
actually opened, so a window sitting on the password screen blocks nothing, and
it belongs to the process (`flock`, or `LockFileEx` on Windows), so a crash
releases it rather than stranding it.

## Security model

### The four modes

Chosen on first run, changeable under `F1` → Security. The vault is always
encrypted; the modes differ in what is asked of you and in what an attacker
needs.

| Mode | Asked at startup | Someone who copies `config.enc` needs |
|---|---|---|
| 1. No prompt | nothing | this machine's credential-store entry — which does not travel with the file |
| 2. Password | password | your password |
| 3. Password + code | password, then a code | your password |
| 4. Code only | a code | your password |

Under the hood every mode is the same shape: a random 32-byte master key
encrypts the vault, and each unlock method holds that key wrapped under its own
key-encryption key. Changing your password rewraps 32 bytes; it does not
re-encrypt the vault.

**What it protects against.** Someone who gets a copy of `config.enc` — a stolen
laptop, a leaked backup, a synced dotfile repo — cannot read your servers or
credentials. Password slots are derived with Argon2id and every slot descriptor
is bound as AEAD additional data, so rolling the stored KDF parameters back to
something cheap fails the authentication tag rather than silently weakening the
derivation.

**Modes 1 and 4 bind the vault to this machine.** Their key material lives in
the OS credential store (Secret Service on Linux, Keychain on macOS, Credential
Manager on Windows), *outside* the config directory. On Windows the entry is
called `<vault-id>.ssh-control` and is stored for this machine only, so it does
not follow a roaming profile. Copy the vault elsewhere and that key does not come with
it, so the copy falls back to the password — which is exactly why mode 4 keeps
one. These two modes are offered only when a credential store is actually
reachable; on a headless server there usually is none, and the setup screen says
so rather than quietly downgrading you.

**Mode 1 has no other way in unless you set one.** Setup offers an optional
master password. Skip it and losing the credential-store entry — an OS
reinstall, a cleared keyring — loses the vault permanently.

**Changing mode keeps your credentials.** There is one master password and one
authenticator, and the modes are ways of combining them, so a change asks only
for what the vault does not hold yet. The other side of that: a factor a mode
stops using is switched off, not erased. In mode 1 a stored master password
still opens the vault, and the authenticator secret is still inside it. The
Security tab lists both as `stored, not asked for in this mode`.

**Replacing a lost authenticator.** `F1` → Security → Change authenticator asks
for the master password, shows a new secret, and commits it only once you have
typed its first code; from then on the old one is refused. Once no mode is using
the authenticator, the same tab can erase it from the vault outright.

**When mode 4 asks for the password.** When this machine has no credential-store
entry for the vault, after five wrong codes in a row, when a code is reused, and
once every 30 days so the password does not quietly rot in your memory.

**TOTP is not cryptographic strength.** Verifying a code means holding the
shared secret, so anyone who holds the file holds the secret too. A code stops
someone at your keyboard; it does nothing against someone with a copy of the
vault. That is why every mode with a code also has a password behind it, and why
mode 4's real security is the password, not the code. A code is accepted once —
reusing one inside its ~90-second validity window is refused and escalates to
the password.

**Idle auto-lock.** After 15 minutes without a keypress the vault re-locks and
the master key is wiped from memory. Change the timeout — Off, 1, 5, 15, 30 or
60 minutes — under `F1` → Auto-lock. The timer never interrupts a live SSH
session or a running script, and `l` still locks immediately.

**What it does not protect against.** While the vault is unlocked, the key and
the decrypted credentials are in process memory. Credentials are held in buffers
that are wiped when dropped, but this is not a defense against malware or
another process running as your user — which can also simply ask the credential
store for the device key.

**Credentials are stored, not referenced.** Passwords and key passphrases are
kept inside the encrypted vault so connecting requires no further prompting.
They are redacted from all debug output, but they are on disk. In any mode with
a password slot, the vault at rest is exactly as strong as that password.
Choose a strong one.

### Upgrading from the old TOTP-only mode

Earlier versions had a TOTP-only mode that kept its secret in plain text in
`totp-only.secret`, because the app had to read it before you typed anything.
Anyone who could read that file could open the vault without ever producing a
code.

That mode is gone. The first launch after upgrading asks you to set a password,
then converts the vault to mode 4: the secret moves into the OS credential
store, the password is kept for when a code is not enough, and the plaintext
file is deleted — only after the replacement has been written and proved to
open.

## Development

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
```

These are exactly what CI runs on every push. Note the source is *not*
rustfmt-formatted — it uses a deliberately compact hand style, so there is no
`cargo fmt` gate.

Releases are cut by pushing a version tag. The tag, `Cargo.toml` and
`packaging/arch/PKGBUILD` must all carry the same version or the release
workflow fails before building anything:

```sh
git tag v0.2.0 && git push origin v0.2.0
```

`examples/gen_totp_code.rs` prints the current code for a base32 secret, which
is handy for exercising the 2FA flows without an authenticator app:

```sh
cargo run --example gen_totp_code -- JBSWY3DPEHPK3PXP
```

## License

MIT — see [LICENSE](LICENSE).
