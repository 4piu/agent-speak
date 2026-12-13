Agent Speak as a Docker image.

- **Docker:** `ghcr.io/4piu/agent-speak` runs Agent Speak as a server you
  use through its web page, with speech on your phones and browsers.
  Everything it keeps, including speech engines and their models, lives in
  one volume. See [Run it in Docker](https://github.com/4piu/agent-speak/blob/master/docs/docker.md).
- **Settings from the environment:** `AGENT_SPEAK_WEBRTC_ADDRESS`,
  `AGENT_SPEAK_WEBRTC_PORT`, `AGENT_SPEAK_WEBRTC_TCP_PORT`,
  `AGENT_SPEAK_PUBLIC_NAME` and `AGENT_SPEAK_TRUSTED_PROXY` set the matching
  `serve` options; lists are separated by commas.
- **Command line:** `token`, `user`, `guest`, `device remove`, `edit` and
  `config list/get/set/unset` now read `AGENT_SPEAK_DATA_DIR`, like `serve`.
  Before, they used the default data folder even when the server used
  another one.
- **Docs:** the server, phone, troubleshooting and engine pages match what
  the web page does; a broken link is fixed.
