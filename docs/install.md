# Install Agent Speak

You need Windows with speech services, macOS 15 or later, or 64-bit Intel/AMD
Linux with ALSA audio and glibc 2.39 or later (Ubuntu 24.04, Debian 13, Fedora
40 or newer). On Linux, speech also needs a [speech engine](speech-engines.md).

The installer downloads the latest release, checks its checksum and installs
it for your user. Run the same command again to update; your settings are
kept. Stop Agent Speak first, especially on Windows, where a running program
can't be replaced.

At the end it offers to create a
[profile](on-your-computer.md#settings-profiles) and to register Agent Speak
with Codex or Claude Code if it finds them. When it registers Agent Speak, it
points it at that profile only (`serve --config ~/.agent-speak.toml`). It
never replaces an existing profile or registration; it checks an existing
profile and tells you if it has a problem, such as being written for an older
version. Add `--no-setup` (macOS, Linux) or `-NoSetup` (Windows) to install
only the program.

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

It installs to `~/.local/bin/agent-speak` (or `$XDG_BIN_HOME`). If that folder
isn't on your `PATH`, it offers to add it in your shell's startup file
(`~/.zshrc`, `~/.bashrc`, `~/.bash_profile` on macOS, or `~/.profile`); open a
new terminal afterwards.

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

**Docker:** the image `ghcr.io/4piu/agent-speak` runs Agent Speak as a
server you use through its web page. See [Run it in Docker](docker.md).

Release archives and their `.sha256` checksums are on
[GitHub Releases](https://github.com/4piu/agent-speak/releases); see
[Release integrity](release-integrity.md) for what the checksums prove.

To build from source, run `cargo build --release --locked` with Rust 1.89 or
later. Linux also needs its ALSA development package.
