# On Windows

## Check the download

The exe is not signed, so a copy downloaded with a browser gets the "Windows
protected your PC" prompt on its first run. Check the zip against `SHA256SUMS`
from the same release before you allow it:

```powershell
$zip = "ssh-control-0.7.0-x86_64-windows.zip"
(Get-FileHash $zip).Hash -eq (Select-String $zip SHA256SUMS).Line.Split()[0]
Unblock-File $zip   # before unpacking, and only after a True above
```

## Differences

**Terminal.** [Windows Terminal](https://aka.ms/terminal) is the recommended place
to run it. The older console window understands the same escape sequences, but
has had less testing.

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
