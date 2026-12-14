# Troubleshooting

- **Nothing plays.** `agent-speak config validate` shows which profiles load
  and what's wrong with them. `agent-speak device list` shows the speakers
  Agent Speak can see. As a server, check that the device is on the workspace's
  **Devices** tab, and in **Settings › Devices** that it isn't off.
- **Linux, no sound.** Check that `aplay -l` lists your sound card. PipeWire
  needs `pipewire-alsa`; PulseAudio needs its ALSA plugin. In an LXC
  container, see [Linux container audio](linux-containers.md).
- **Linux, no speech.** Check that `utterpipe-espeak-ng` (or the engine your
  profile names) is next to `agent-speak` or on your `PATH`; `agent-speak
  provider info` says which one it found. As a server, install one in
  **Settings › Engines**.
- **A phone stopped playing.** See
  [Phones and browsers](phones-and-browsers.md#if-it-stops-playing).
- **An agent can't connect to the server.** Check its key on **Agents**, and
  that the workspace it uses includes it. An agent without a key needs a
  workspace with **Anonymous agents** on.
- **More detail.** Messages go to the terminal's error output (stderr). For
  more of them, raise the log level: as a server, in **Settings** or with
  `agent-speak config set server.log_level debug`; on your computer, in the
  `[logging]` section of your profile.
