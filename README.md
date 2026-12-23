<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg"><img src=".github/assets/banner-light.svg" width="100%" alt="ssh-control: every server you connect to, in one encrypted file on your own machine"></picture>

An SSH connection manager with a terminal UI. Servers, credentials and scripts live in a single encrypted file on your machine, and nothing is synced or uploaded. Connecting gives you a real PTY, so `vim`, `htop`, `tmux` and Ctrl+C behave as they do under plain `ssh`.

<p><a href="https://github.com/TA2PWD/ssh-control/releases/latest"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/download-dark.svg"><img src=".github/assets/download-light.svg" height="44" alt="Download"></picture></a><a href="docs/usage.md"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/usage-dark.svg"><img src=".github/assets/usage-light.svg" height="44" alt="Usage"></picture></a><a href="docs/security.md"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/security-dark.svg"><img src=".github/assets/security-light.svg" height="44" alt="Security model"></picture></a></p>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/screen-dark.svg"><img src=".github/assets/screen-light.svg" width="100%" alt="The server list, with the details of the selected server"></picture>

## What it does

- **Encrypted vault.** AES-256-GCM, with a key derived by Argon2id. Four security modes, from no prompt to password plus code.
- **Two ways to connect.** Full screen, or in a pane with the app still around it.
- **File browser.** Local on one side, the server on the other. Copies files and whole folders, over a hand-written SFTP client.
- **Scripts per server.** Chains of commands with conditions and timeouts, run by hand, on connect, or on several servers.
- **Port forwards**, and import from `~/.ssh/config`.
- **Host key checks.** The fingerprint is pinned on first connect, and a mismatch refuses the connection.
- **System info.** CPU, RAM, disk and GPU of each server, next to its name.
- **Four languages.** English, Turkish, Spanish and Russian.

## Install

Runs on Linux, macOS, the BSDs, and Windows 10 1809 or later. Get the file for your system from the [latest release](https://github.com/TA2PWD/ssh-control/releases/latest), then:

```sh
# Debian 12+, Ubuntu 22.04+
sudo dpkg -i ssh-control_0.7.0-1_amd64.deb

# Fedora 37+, RHEL
sudo rpm -i ssh-control-0.7.0-1.x86_64.rpm

# Arch
sudo pacman -U ssh-control-0.7.0-1-x86_64.pkg.tar.zst

# Other Linux
tar xzf ssh-control-0.7.0-x86_64-linux.tar.gz
sudo install -Dm755 ssh-control-0.7.0-x86_64-linux/ssh-control /usr/local/bin/ssh-control
```

**Windows:** unpack the zip and run `ssh-control.exe` in [Windows Terminal](https://aka.ms/terminal). The exe is not signed, so [check the download first](docs/windows.md#check-the-download).

**macOS, BSD, or from source:** you need Rust 1.89 or later, CMake and a C compiler. On Windows, the C++ build tools of Visual Studio.

```sh
cargo build --release
./target/release/ssh-control
```

On Arch, `cd packaging/arch && makepkg -si` builds a package from source.

## Start

Run `ssh-control`, choose a security mode, then press `a` to add a server and `Enter` to connect. `F2` explains the screen you are on.

From a shell:

```sh
ssh-control list              # the servers, never the credentials
ssh-control connect web       # unlock, then straight to the shell
```

## Documentation

- [Usage](docs/usage.md): keys, command line, file transfers, where files are kept
- [Security model](docs/security.md): the four modes, what is protected and what is not
- [Windows](docs/windows.md): checking the download, ssh agent, file names, keys
- [Development](docs/development.md): tests and releases

## License

[MIT](LICENSE)
