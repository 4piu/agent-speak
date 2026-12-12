Agent Speak 0.3.0 can run as a server with a web page, and play agents'
speech on phones and other browsers, even with the phone locked.

New:

- **Web page** (`serve --http ADDRESS --web`): watch and stop what's playing,
  add devices, connect agents, and change settings from a browser.
- **Phones and browsers as speakers.** Add one by scanning a code; it keeps
  playing with the screen locked. Agents address devices by name or by tag.
- **Agents on other machines** connect over the network with their own key.
- **Workspaces**, one per project: which agents and devices it includes,
  whether agents may speak any text, its voice, volume and history.
- **Soundboards**: upload sounds or write fixed phrases that agents play by
  name.
- **Speech engines from Settings**: install, update and choose eSpeak NG,
  Pocket TTS or an OpenAI-compatible service.
- **Several speeches at once**: a long speech no longer holds up a short one.
- `config list/get/set/unset` and `edit` change the server's settings from a
  terminal; a running server applies them.

Before you upgrade:

- **Commands were renamed:** `devices` is now `device list`, `init` is
  `config create`, and `validate` is `config validate`.
- **Profiles need updating.** Outputs are now listed as `[[outputs.devices]]`
  with a name and tags, and every playback call names a device or a tag.
  Write a fresh profile with `agent-speak config create` and copy your
  settings over; `agent-speak config validate` points at anything left.
- **Playing any local file was removed** (`play_audio_source` and
  `arbitrary_local_audio`). Audio cues in your profile still play the files
  they name.
- **Speech engines must be updated** to eSpeak NG 0.2.0, Pocket TTS 0.3.0 or
  OpenAI HTTP 0.2.0 or later. Older engines are refused at start.
- **Update the VS Code extension** to the version released alongside this one.

Release binaries and tags are still unsigned; a SHA-256 file is published
beside every archive.
