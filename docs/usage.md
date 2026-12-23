# Usage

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

Settings (`F1`) covers the UI language, changing the master password, and the
two-factor / TOTP modes.

While `/` is open every key is filter text, so the single-letter shortcuts are
unavailable until `Enter` (connect, keeping the filter) or `Esc` (clear it).

## From a shell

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
