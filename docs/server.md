# Run Agent Speak as a server

As a server, Agent Speak has a web page for watching and managing it. Agents
connect over the network, from this computer or from others, and speech can
play on this computer's speakers or on any [phone or browser](phones-and-browsers.md)
you connect.

```sh
agent-speak serve --http 127.0.0.1:8787 --web
```

Open <http://127.0.0.1:8787>. It starts on the listen page, which plays
speech in this browser; its gear button opens everything else, and the
headphones button there brings you back, with a green dot while this
browser is listening. The first time, you're signed in
automatically, there's one workspace, *Default*, and a setup guide on
**Activity** walks you through adding a device and an agent.

The pages are in your browser's language when it's Arabic, Chinese
(Simplified), English, French, Japanese, Russian or Spanish, and in English
otherwise. To choose another, use the language button beside the theme
button, or **Settings › Appearance**. The choice is kept for this browser.

![The Devices page](images/devices-light.png)

## The pages

The menu beside the logo switches workspace: one per project, each with its
own address for agents. **New workspace…** adds one. Every tab below shows the
current workspace.

- **Activity**: what's playing now and what played recently. When this
  browser is a device, its card from the listen page comes first.
  **Stop all** stops what's playing and waiting on every device.
  **See all** opens the full history.
- **Devices**: where this workspace's agents play, in the order used when an
  agent names no device. Drag a device to change the order. **Add device**
  adds one of your other devices; **Connect device…** pairs a phone or plays
  in this browser. Click a device to rename it, tag it so agents can address
  several at once, or set its volume.
- **Agents**: the agents that may play here, and **Anonymous agents**.
  **Add agent › Connect agent…** gives you the exact command for Claude Code,
  Codex and others, with the agent's key in it. The key is shown once.
- **Sounds**: the soundboards this workspace's agents may play, made of
  uploaded sounds and fixed phrases that agents play by name. **Edit** a
  board to add phrases or upload files or a folder. **Play** previews an item
  in your browser, not on your devices; a phrase uses the workspace's voice.
- **Settings**: this workspace's name and address, whether agents may speak
  any text and how much, its voice and volume, and whether history keeps what
  was said. Below, for every workspace: all devices, agents and soundboards,
  speech engines, your password and signed-in browsers, limits, network
  addresses and the activity log.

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
  workspace does at first. Switch it off on the workspace's **Agents** tab;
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
