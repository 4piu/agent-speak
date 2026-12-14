# Run Agent Speak as a server

As a server, Agent Speak has a web page for watching and managing it. Agents
connect over the network, from this computer or from others, and speech can
play on this computer's speakers or on any [phone or browser](phones-and-browsers.md)
you add.

```sh
agent-speak serve --http 127.0.0.1:8787 --web
```

Open <http://127.0.0.1:8787>. The first time, you're signed in automatically,
there's one workspace, *Default*, and a setup guide walks you through adding
a device and an agent.

![The Devices page](images/devices-light.png)

## The pages

- **Activity**: what's playing now and what played recently, with **Skip**
  and **Stop all**. **See all** opens the full history.
- **Devices**: where speech plays. *This computer* lists its speakers;
  *Browsers* lists phones and other browsers, and **Add phone** adds one.
  Switch each device on or off, and give it tags so agents can address
  several at once.
- **Agents**: **Connect agent** gives you the exact command for Claude Code,
  Codex and others, with the agent's key in it. The key is shown once.
- **Workspaces**: one per project. Each has its own address for agents, and
  chooses its devices and agents, where agents play when they name no device
  (**Default order**), whether agents may speak any text, which
  soundboards they may play, its voice and volume, and whether history keeps
  what was said.
- **Sounds**: soundboards of uploaded sounds and fixed phrases that agents
  play by name. Upload several files at once, or a whole folder. **Play**
  previews an item in your browser, not on your devices; a phrase uses the
  default workspace's voice.
- **Settings**: speech engines (install, set up, update, remove), your
  password and signed-in browsers, network addresses, limits, and the
  activity log.

![The Workspaces page](images/workspaces-light.png)

## Where settings are kept

In this mode, settings live in the server's data folder. A
[profile](on-your-computer.md#settings-profiles), if one is found, still
supplies its speech engine, shown as *On this computer* in **Settings ›
Engines**; its `[[outputs.devices]]` are ignored.

| System | Data folder |
| --- | --- |
| Linux | `~/.local/share/agent-speak/server` |
| macOS | `~/Library/Application Support/Agent Speak/server` |
| Windows | `%LOCALAPPDATA%\Agent Speak\server` |

Change it with `--data-dir`. You can also change settings from a terminal:
see [Command line](command-line.md). If you used a profile before, its audio
cues are copied once into a soundboard called *Imported*.

To run it in a container, see [Run it in Docker](docker.md).

## Reaching it from other machines

To let phones and agents on your network connect, listen on an address they
can reach:

```sh
agent-speak serve --http 0.0.0.0:8787 --web
```

Before you do:

- **Set a password:** `agent-speak user password`. Until you do, every browser
  that opens the page is signed in.
- **Decide about anonymous agents.** An agent that sends no key is anonymous.
  A workspace with **Anonymous agents** switched on accepts it; the default
  workspace does at first. Switch it off on **Workspaces**;
  `agent-speak guest disable` does it for the default workspace.
- **Plain HTTP isn't encrypted.** Anyone on the same network can read what's
  sent, including passwords and what agents say. Use a network you trust, a
  VPN, or a reverse proxy that serves HTTPS.
- **Open the audio ports.** Browsers receive audio on UDP port 8787 (the same
  number as the web port) and, if UDP is blocked, on TCP port 8788. Change them
  with `--webrtc-port` and `--webrtc-tcp-port`. If browsers reach this machine
  through an address it doesn't have itself (port forwarding, NAT), give that
  address with `--webrtc-address`.

## Behind a reverse proxy

Add `--trusted-proxy ADDRESS` (an address or a range such as `10.0.0.0/8`) so
Agent Speak sees each browser's real address. If the proxy changes the `Host`
header, also add `--public-name https://your.name`. The proxy must pass the
web port through; audio goes straight to the UDP and TCP ports above.

`agent-speak serve --help` lists every option.
