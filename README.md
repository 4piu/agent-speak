# Agent Speak: let your AI agents talk

[![CI](https://github.com/4piu/agent-speak/actions/workflows/ci.yml/badge.svg)](https://github.com/4piu/agent-speak/actions/workflows/ci.yml)

Agent Speak is a [Model Context Protocol (MCP)](https://modelcontextprotocol.io/)
server for Windows, macOS and Linux. It lets an AI agent, such as Claude Code
or Codex, speak out loud: a short summary when a task is done, or a warning
when it needs you. You decide which voices, sounds and speakers it may use.

You can run it two ways:

- **On your computer.** Your agent's app starts Agent Speak and the agent
  speaks through this computer's speakers. Nothing listens on the network.
- **As a server with a web page.** Agents on this computer or on other
  machines connect over the network, and the speech can play on this
  computer or on any phone or browser you add, even with the phone locked.

Agent Speak is pre-release software.

## Contents

- [Install](#install)
- [Use it on your computer](#use-it-on-your-computer)
- [Run it as a server](#run-it-as-a-server)
- [Command line](#command-line)
- [Speech engines](#speech-engines)
- [What agents can do](#what-agents-can-do)
- [Troubleshooting](#troubleshooting)
- [More documentation](#more-documentation)

## Install

You need Windows with speech services, macOS 15 or later, or Linux with ALSA
audio. On Linux, speech also needs a speech engine (see
[Speech engines](#speech-engines)).

The installer downloads the latest release, checks its checksum and installs
it for your user. Run the same command again to update. Your settings are kept.
Stop Agent Speak first, especially on Windows, where a running program can't
be replaced.

At the end it offers to create a profile and to register Agent Speak with
Codex or Claude Code if it finds them. It never replaces an existing profile
or registration. Add `--no-setup` (Unix) or `-NoSetup` (PowerShell) to install
only the program.

### Windows

```powershell
irm https://raw.githubusercontent.com/4piu/agent-speak/master/install.ps1 | iex
```

It installs to `%LOCALAPPDATA%\Programs\UtterPipe\bin\agent-speak.exe` and adds
that folder to your `PATH`. Open a new terminal to use it. To uninstall:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/4piu/agent-speak/master/install.ps1))) -Uninstall
```

### macOS and Linux

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/agent-speak/master/install.sh | sh
```

It installs to `~/.local/bin/agent-speak` (or `$XDG_BIN_HOME`). Add that folder
to `PATH` if the installer asks you to. To uninstall, add `-s -- --uninstall`
after `sh`.

On macOS, releases aren't signed or notarized yet. After the checksum check,
macOS may ask you to allow the program in System Settings › Privacy & Security.

On Linux, Agent Speak plays through ALSA. On Arch, Manjaro, Debian and Ubuntu
the installer checks for the ALSA libraries and, if you use PipeWire, for
`pipewire-alsa`, and offers the install command if anything is missing. It
never installs packages without asking. Use `-s -- --skip-audio-check` to skip
the check.

### Other ways to install

Release archives and their `.sha256` checksums are on
[GitHub Releases](https://github.com/4piu/agent-speak/releases). To build from
source, run `cargo build --release --locked` with Rust 1.89 or later; Linux
also needs its ALSA development package.

## Use it on your computer

Your agent's app (the MCP host) starts `agent-speak serve` and talks to it
directly. Running `serve` yourself in a terminal just waits for that app.

1. Check that the settings load: `agent-speak config validate`. This plays
   nothing.
2. Register Agent Speak with your agent's app (below), using the full path to
   the program.
3. Restart the app, then ask the agent: *Say "Agent Speak is ready" out loud.*

**Claude Code**

```sh
claude mcp add --scope user agent-speak -- /full/path/to/agent-speak serve
```

**Codex**

```sh
codex mcp add agent-speak -- /full/path/to/agent-speak serve
```

**VS Code**: install the
[Agent Speak extension](https://marketplace.visualstudio.com/items?itemName=4piu.agent-speak).
It brings its own copy of Agent Speak and registers it for you. Don't also
register the standalone program unless you want two of them.

**Other apps** usually take a JSON entry like this:

```json
{
  "mcpServers": {
    "agent-speak": {
      "command": "/full/path/to/agent-speak",
      "args": ["serve"]
    }
  }
}
```

Agent Speak doesn't ask before each sound. If you want the agent to speak
without asking you each time, approve only the tools you've reviewed in your
app's settings.

### Settings for this mode: profiles

Without any settings file, Agent Speak uses safe defaults: agents may speak any
text, and there are no audio cues or history. On Windows and macOS it uses the
system voice; on Linux it looks for the `utterpipe-espeak-ng` engine.

To change that, write a profile, a TOML file:

```sh
agent-speak config create --output ~/.agent-speak.toml
agent-speak config validate
```

Agent Speak reads these profiles when they exist, each one overriding the one
before:

| Profile | Windows | macOS and Linux |
| --- | --- | --- |
| System | `%ProgramData%\Agent Speak\agent-speak.toml` | `/etc/agent-speak.toml` |
| Your user | `%USERPROFILE%\.agent-speak.toml` | `~/.agent-speak.toml` |
| Current folder | `.\.agent-speak.toml` | `./.agent-speak.toml` |

`config validate` lists the files it loaded. To use one file and nothing else,
pass `serve --config /full/path/to/profile.toml`; to ignore every file, pass
`serve --no-config`. A file that can't be read or has a mistake stops Agent
Speak with an error; it never runs on half a profile.

A profile has these sections. The [examples](examples/) are complete profiles
to start from.

| Section | What it sets |
| --- | --- |
| `[permissions]` | Whether agents may speak any text |
| `[playback]` | Volume (gain) range and default, queue length, sounds at once |
| `[[outputs.devices]]` | Names and tags for this computer's speakers |
| `[tts]` | The speech engine, its voice, and the longest text |
| `[logging]` | Diagnostics and optional history |
| `[[audio_cues]]` | Fixed phrases or sound files agents may play by name |

## Run it as a server

```sh
agent-speak serve --http 127.0.0.1:8787 --web
```

Open <http://127.0.0.1:8787> in a browser. The first time, you're signed in
automatically and there's one workspace, *Default*. The pages:

- **Activity**: what's playing now and what played recently; **See all**
  opens the full history.
- **Devices**: where speech plays. *This computer* lists its speakers; under
  *Browsers*, add phones and other browsers. Switch each one on or off, and
  give it tags to address several at once.
- **Agents**: connect an agent. *Connect an agent* gives you the exact command
  for Claude Code, Codex and others, with the agent's key in it. The key is
  shown once.
- **Workspaces**: one per project. Each has its own address for agents, and
  chooses which agents and devices it includes, whether agents may speak any
  text, which soundboards they may play, its voice and volume, and whether
  history keeps what was said.
- **Sounds**: soundboards of uploaded sounds and fixed phrases that agents
  play by name.
- **Settings**: speech engines (install, update, choose), your password and
  signed-in browsers, network addresses, limits and the activity log.

Settings for this mode live in the server's data folder, not in profiles.
The default folder is `~/.local/share/agent-speak/server` on Linux,
`~/Library/Application Support/Agent Speak/server` on macOS, and
`%LOCALAPPDATA%\Agent Speak\server` on Windows; change it with `--data-dir`.
If you used a profile before, its audio cues are copied once into a soundboard
called *Imported*.

### Phones and other browsers

On the phone, open the server's address and choose **Listen on this device**
(sign in first if you set a password), or, on a signed-in screen, choose
**Add a device** and scan the code with the phone. Then tap **Listen** and keep
the tab open. You can lock the phone. See
[Phones and browsers](docs/phones-and-browsers.md) for what each status means
and how to keep it playing.

### Reaching it from other machines

To let phones and agents on your network connect, listen on an address they
can reach:

```sh
agent-speak serve --http 0.0.0.0:8787 --web
```

Before you do:

- **Set a password**: `agent-speak user password`. Until you do, every browser
  that opens the page is signed in.
- **Decide about guests.** An agent that sends no key is a *guest*, and may use
  a workspace that allows guests (the default one does, at first). Turn that
  off per workspace, or for all with `agent-speak guest disable`.
- **Plain HTTP isn't encrypted.** Anyone on the same network can read what's
  sent, including passwords and what agents say. Use it on a network you trust,
  or over a VPN, or put it behind a reverse proxy that serves HTTPS.
- **Open the audio ports.** Browsers receive audio on UDP port 8787 (the same
  number as the web port) and, if UDP is blocked, on TCP port 8788. Change them
  with `--webrtc-port` and `--webrtc-tcp-port`. If browsers reach this machine
  through an address it doesn't have itself (port forwarding, NAT), give that
  address with `--webrtc-address`.

Behind a reverse proxy, add `--trusted-proxy ADDRESS` (an address or a range
such as `10.0.0.0/8`) so Agent Speak sees each browser's real address. If the
proxy changes the `Host` header, also add `--public-name https://your.name`.

## Command line

| Command | What it does |
| --- | --- |
| `serve` | Run Agent Speak (see the two modes above); `serve --help` lists every option |
| `config create`, `config validate` | Write or check a profile |
| `config list`, `get`, `set`, `unset` | Read or change the server's settings, such as `server.longest_sound_seconds` |
| `edit workspace\|soundboard\|device ID`, `edit server` | Change one of them in your text editor; saved when you close it |
| `token create`, `list`, `revoke` | Manage agent keys |
| `user list`, `user password` | Manage the web page's password |
| `guest enable`, `disable`, `status` | Allow or refuse agents without a key |
| `device list`, `device remove` | List speakers and browsers, or remove a browser |
| `voices` | List the Windows or macOS system voices |
| `provider`, `prepare` | Inspect a speech engine and install its voices or models |

A running server picks up changes made with `config set` and `edit` within a
few seconds. `edit` checks your changes when you close the editor: if
something is wrong, it reopens with the errors listed. In a soundboard you can
name a local sound file, which is checked and copied in. Every server command
takes `--data-dir` if the server uses a different data folder.

## Speech engines

On Windows and macOS, Agent Speak can use the system voices with no extra
setup. It can also use these engines, which are separate programs:

| Engine | What it is |
| --- | --- |
| [`utterpipe-espeak-ng`](https://github.com/4piu/utterpipe-espeak-ng) | eSpeak NG: small, offline, robotic. The default on Linux |
| [`utterpipe-pocket-tts`](https://github.com/4piu/utterpipe-pocket-tts) | Pocket TTS: natural voices, offline, needs a model download |
| [`utterpipe-openai-http`](https://github.com/4piu/utterpipe-openai-http) | Any OpenAI-compatible speech service, local or online |

With the web page, install, update and choose engines in **Settings**; each
workspace picks its voice. With profiles, put the engine's program next to
`agent-speak` or on your `PATH`, and name it in `[tts]`:

```toml
[tts]
provider = "utterpipe-espeak-ng"
```

[Engine configuration](docs/provider-configuration.md) covers each setting.
An engine runs with your user's permissions, and an online service receives
every text that's spoken.

## What agents can do

| Tool | What it does |
| --- | --- |
| `get_audio_capabilities` | Lists the devices, tags and limits the agent may use |
| `speak_text` | Speaks a text, if the workspace or profile allows it |
| `list_audio_cues`, `play_audio_cue` | Lists and plays sounds and phrases by name, if there are any |
| `get_playback_status` | Says whether an item is waiting, playing, done or failed |
| `cancel_playback` | Stops one item |

Each call names a device or a tag. A tag plays on every listening device that
carries it. Each device has its own queue: a new item waits its turn
(`enqueue`), stops what's playing (`interrupt`), or plays alongside it (`mix`),
if allowed. A call returns as soon as the item is queued; *completed* means it
finished playing, not that someone heard it.

Agents never get file paths or spoken text back from status calls. They can't
play files from your disk; they play only the sounds you uploaded or listed.

## Troubleshooting

- `agent-speak config validate` shows which profiles load and what's wrong
  with them.
- `agent-speak device list` shows the speakers Agent Speak can see.
- On Linux, check that `aplay -l` lists your sound card. PipeWire needs
  `pipewire-alsa`; PulseAudio needs its ALSA plugin.
- If a phone stops playing, see
  [Phones and browsers](docs/phones-and-browsers.md#if-it-stops-playing).
- Messages go to the terminal's error output (stderr). Use `--log-level info`
  or `debug` for more.

**Why not Siri or Narrator voices?** Apple and Microsoft don't let other apps
use them. Agent Speak lists only the voices the system makes available.

## More documentation

- [Phones and browsers](docs/phones-and-browsers.md): listening on a phone,
  statuses, and keeping it playing
- [Engine configuration](docs/provider-configuration.md): every setting for
  speech engines in a profile
- [Linux containers](docs/linux-containers.md): sound inside an LXC container
- [Security](SECURITY.md): what Agent Speak protects, and how to report a
  problem
- [Release integrity](docs/release-integrity.md): checking downloads
- [Third-party notices](THIRD_PARTY_NOTICES.md): licences of included software

## License

[Apache License 2.0](LICENSE).
