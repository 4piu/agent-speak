# Install Agent Speak

You need Windows with speech services, macOS 15 or later, or Linux with ALSA
audio. On Linux, speech also needs a [speech engine](speech-engines.md).

The installer downloads the latest release, checks its checksum and installs
it for your user. Run the same command again to update; your settings are
kept. Stop Agent Speak first, especially on Windows, where a running program
can't be replaced.

At the end it offers to create a [profile](on-your-computer.md#settings-profiles)
and to register Agent Speak with Codex or Claude Code if it finds them. It
never replaces an existing profile or registration. Add `--no-setup` (macOS,
Linux) or `-NoSetup` (Windows) to install only the program.

## Windows

```powershell
irm https://raw.githubusercontent.com/4piu/agent-speak/master/install.ps1 | iex
```

It installs to `%LOCALAPPDATA%\Programs\UtterPipe\bin\agent-speak.exe` and adds
that folder to your `PATH`. Open a new terminal to use it.

To uninstall (your settings are kept):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/4piu/agent-speak/master/install.ps1))) -Uninstall
```

## macOS and Linux

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/agent-speak/master/install.sh | sh
```

It installs to `~/.local/bin/agent-speak` (or `$XDG_BIN_HOME`). Add that folder
to your `PATH` if the installer asks you to.

To uninstall (your settings are kept):

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/agent-speak/master/install.sh | sh -s -- --uninstall
```

**macOS:** releases aren't signed or notarized yet. After the checksum check,
macOS may ask you to allow the program in System Settings › Privacy &
Security.

**Linux:** Agent Speak plays through ALSA. On Arch, Manjaro, Debian and Ubuntu
the installer checks for the ALSA libraries and, if you use PipeWire, for
`pipewire-alsa`, and offers the install command if anything is missing. It
never installs packages without asking. To skip the check:

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/agent-speak/master/install.sh | sh -s -- --skip-audio-check
```

## Other ways to install

Release archives and their `.sha256` checksums are on
[GitHub Releases](https://github.com/4piu/agent-speak/releases); see
[Release integrity](release-integrity.md) for what the checksums prove.

To build from source, run `cargo build --release --locked` with Rust 1.89 or
later. Linux also needs its ALSA development package.
