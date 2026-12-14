# Use Agent Speak on your computer

In this mode your agent's app (the MCP host, such as Claude Code or Codex)
starts Agent Speak itself, and the agent speaks through this computer's
speakers. Nothing listens on the network. Running `agent-speak serve` yourself
in a terminal just waits for that app.

## Connect your agent

1. Check that the settings load: `agent-speak config validate`. This plays
   nothing.
2. Register Agent Speak with your agent's app, using the full path to the
   program.
3. Restart the app, then ask the agent: *Say "Agent Speak is ready" out loud.*

**Claude Code**

```sh
claude mcp add --scope user agent-speak -- /full/path/to/agent-speak serve
```

**Codex**

```sh
codex mcp add agent-speak -- /full/path/to/agent-speak serve
```

**VS Code:** install the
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

The installer puts the program in `%LOCALAPPDATA%\Programs\UtterPipe\bin\agent-speak.exe`
on Windows and `~/.local/bin/agent-speak` on macOS and Linux. Write the full
path out; some apps don't expand `~` or `%LOCALAPPDATA%`.

Agent Speak doesn't ask before each sound. If you want the agent to speak
without asking you each time, approve only the tools you've reviewed in your
app's settings. See [What agents can do](agent-tools.md).

## Settings: profiles

Without any settings file, Agent Speak uses safe defaults: agents may speak any
text, and there are no audio cues or history. On Windows and macOS it uses the
system voice; on Linux it looks for the `utterpipe-espeak-ng`
[speech engine](speech-engines.md).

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

A profile has these sections. The [examples](../examples/) are complete
profiles to start from.

| Section | What it sets |
| --- | --- |
| `[permissions]` | Whether agents may speak any text |
| `[playback]` | Volume (gain) range and default, queue length, sounds at once |
| `[[outputs.devices]]` | Names and tags for this computer's speakers |
| `[outputs]` `default_order` | Where agents play when they name no device or tag |
| `[tts]` | The speech engine, its voice, and the longest text |
| `[logging]` | Diagnostics and optional history |
| `[[audio_cues]]` | Fixed phrases or sound files agents may play by name |

A profile in the current folder can come from a project you checked out, so
check what `config validate` reports before you trust it.
