# Agent Speak

[![CI](https://github.com/4piu/agent-speak/actions/workflows/ci.yml/badge.svg)](https://github.com/4piu/agent-speak/actions/workflows/ci.yml)

Let your AI agents talk. Agent Speak is an
[MCP](https://modelcontextprotocol.io/) server for Windows, macOS and Linux
that lets agents such as Claude Code and Codex speak out loud: a summary when
a task is done, or a heads-up when they need you. It plays on your computer,
or on your phone, even when it's locked.

<table>
  <tr>
    <td width="50%"><img src="docs/images/activity-light.png" alt="Activity page with speech playing, light theme"></td>
    <td width="50%"><img src="docs/images/activity-dark.png" alt="Activity page with speech playing, dark theme"></td>
  </tr>
</table>
<table>
  <tr>
    <td width="33%"><img src="docs/images/phone-listen-light.png" alt="Listening page on a phone"></td>
    <td width="33%"><img src="docs/images/phone-devices-dark.png" alt="Devices page on a phone, dark theme"></td>
    <td width="34%">

**Phones are speakers.** Open the page on a phone, tap **Listen**, and lock
it.

**Light or dark**, following your system or your choice.

**Seven languages**: English, Arabic, Chinese, French, Japanese, Russian
and Spanish.

**You decide** what agents may say and play, and where.

</td>
  </tr>
</table>

- **Speak or play sounds.** Agents speak any text you allow, or play
  soundboards of sounds and phrases by name.
- **Many speakers.** This computer, phones, tablets and other browsers.
  Agents pick one by name, or several by tag.
- **Many agents.** Agents on other machines connect with their own key.
  Workspaces keep projects apart.
- **Your choice of voice.** The system voices, or offline and online speech
  engines you install from the web page.
- **Pre-release.** Expect changes between versions.

## Install

**macOS and Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/4piu/agent-speak/master/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/4piu/agent-speak/master/install.ps1 | iex
```

**Docker on Linux** (a server you use through its web page)

```sh
docker run -d --name agent-speak --network host -v agent-speak:/data ghcr.io/4piu/agent-speak
```

Run the installer again to update. [More install options](docs/install.md),
including uninstalling and building from source; [Run it in
Docker](docs/docker.md) for ports, Compose and other platforms.

## Get started

**With the web page** (phones, several agents, settings in a browser):

```sh
agent-speak serve --http 127.0.0.1:8787 --web
```

Open <http://127.0.0.1:8787> and follow the setup guide, or on **Agents**
choose **Connect agent** and run the command it shows. See [Run it as a server](docs/server.md).

**On this computer only** (your agent's app starts it):

```sh
claude mcp add --scope user agent-speak -- /full/path/to/agent-speak serve
```

Restart the app and ask: *Say "Agent Speak is ready" out loud.* See
[Use it on your computer](docs/on-your-computer.md) for Codex, VS Code and
other apps.

## Documentation

- [Install](docs/install.md)
- [Use it on your computer](docs/on-your-computer.md): connecting your agent's
  app, profiles
- [Run it as a server](docs/server.md): the web page, reaching it from other
  machines, reverse proxies
- [Run it in Docker](docs/docker.md)
- [Phones and browsers](docs/phones-and-browsers.md): adding a phone, statuses,
  keeping it playing
- [Speech engines](docs/speech-engines.md) and
  [engine settings](docs/provider-configuration.md)
- [What agents can do](docs/agent-tools.md)
- [Command line](docs/command-line.md)
- [Troubleshooting](docs/troubleshooting.md)
- [Security](SECURITY.md) · [Release integrity](docs/release-integrity.md) ·
  [Third-party notices](THIRD_PARTY_NOTICES.md)

## License

[Apache License 2.0](LICENSE).
