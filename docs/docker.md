# Run it in Docker

The image runs Agent Speak as a server you use through its web page. It has
no sound card of its own: speech plays on phones and browsers you add on
**Devices**. Speech engines and their models are installed from **Settings ›
Engines** and kept with everything else in one volume.

The image is `ghcr.io/4piu/agent-speak`, tagged with each release's version
(for example `0.4.0`) and `latest`. It's for 64-bit Intel/AMD Linux.

## Start it

On Linux, the simplest way is the host's network:

```sh
docker run -d --name agent-speak --restart unless-stopped \
  --network host -v agent-speak:/data \
  ghcr.io/4piu/agent-speak
```

Anywhere else, publish the ports and tell Agent Speak the host's address,
because the container's own address isn't one phones can reach:

```sh
docker run -d --name agent-speak --restart unless-stopped \
  -p 8787:8787/tcp -p 8787:8787/udp -p 8788:8788/tcp \
  -e AGENT_SPEAK_WEBRTC_ADDRESS=192.168.1.20 \
  -v agent-speak:/data \
  ghcr.io/4piu/agent-speak
```

Replace `192.168.1.20` with the address phones use to reach this host. Then
open `http://192.168.1.20:8787` and follow the setup guide.

With Docker Compose:

```yaml
services:
  agent-speak:
    image: ghcr.io/4piu/agent-speak
    restart: unless-stopped
    ports:
      - "8787:8787/tcp"
      - "8787:8787/udp"
      - "8788:8788/tcp"
    environment:
      AGENT_SPEAK_WEBRTC_ADDRESS: 192.168.1.20
    volumes:
      - agent-speak:/data
volumes:
  agent-speak:
```

Read [Reaching it from other machines](server.md#reaching-it-from-other-machines)
before others can reach it: set a password with
`docker exec -it agent-speak agent-speak user password`, and decide about
anonymous agents.

## Ports

| Port | For |
| --- | --- |
| 8787 TCP | the web page and agents (`/mcp`) |
| 8787 UDP | audio to phones and browsers |
| 8788 TCP | audio when a network blocks UDP |

The audio ports must be published on the same numbers inside and outside the
container, since browsers are told those numbers. To use other numbers, set
them on both sides:

```sh
docker run -d --name agent-speak \
  -p 9000:8787/tcp -p 9001:9001/udp -p 9002:9002/tcp \
  -e AGENT_SPEAK_WEBRTC_PORT=9001 -e AGENT_SPEAK_WEBRTC_TCP_PORT=9002 \
  -e AGENT_SPEAK_WEBRTC_ADDRESS=192.168.1.20 \
  -v agent-speak:/data \
  ghcr.io/4piu/agent-speak
```

## Settings

| Variable | Same as |
| --- | --- |
| `AGENT_SPEAK_WEBRTC_ADDRESS` | `--webrtc-address`; several, separated by commas |
| `AGENT_SPEAK_WEBRTC_PORT` | `--webrtc-port` |
| `AGENT_SPEAK_WEBRTC_TCP_PORT` | `--webrtc-tcp-port` |
| `AGENT_SPEAK_PUBLIC_NAME` | `--public-name`; several, separated by commas |
| `AGENT_SPEAK_TRUSTED_PROXY` | `--trusted-proxy`; several, separated by commas |

Everything else is set on the web page. Commands run inside the container:
`docker exec -it agent-speak agent-speak token list`, for example. See
[Command line](command-line.md).

## Your data

Accounts, settings, sounds, speech engines and their models are kept in
`/data`. Keep it on a volume, so updating the image keeps them. Pocket TTS's
model alone is several hundred megabytes.

To use a folder on the host instead of a volume, run the container as the
folder's owner, since Agent Speak keeps its data readable only by its own
user:

```sh
docker run -d --name agent-speak --network host \
  --user "$(id -u):$(id -g)" -v "$PWD/agent-speak-data:/data" \
  ghcr.io/4piu/agent-speak
```

## Update

```sh
docker pull ghcr.io/4piu/agent-speak
docker rm -f agent-speak
```

Then start it again with the same command. Phones reconnect on their own.

## Build it yourself

The image is built from the Linux release archive. Unpack one from
[GitHub Releases](https://github.com/4piu/agent-speak/releases), then, from a
checkout of this repository:

```sh
docker build -f Dockerfile -t agent-speak agent-speak-v0.4.0-x86_64-unknown-linux-gnu
```
