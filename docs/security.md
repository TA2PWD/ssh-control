# Security model

## The four modes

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

## Upgrading from the old TOTP-only mode

Earlier versions had a TOTP-only mode that kept its secret in plain text in
`totp-only.secret`, because the app had to read it before you typed anything.
Anyone who could read that file could open the vault without ever producing a
code.

That mode is gone. The first launch after upgrading asks you to set a password,
then converts the vault to mode 4: the secret moves into the OS credential
store, the password is kept for when a code is not enough, and the plaintext
file is deleted — only after the replacement has been written and proved to
open.
