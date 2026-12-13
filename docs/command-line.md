# Command line

| Command | What it does |
| --- | --- |
| `serve` | Run Agent Speak, [on your computer](on-your-computer.md) or [as a server](server.md); `serve --help` lists every option |
| `config create`, `config validate` | Write or check a [profile](on-your-computer.md#settings-profiles) |
| `config list`, `get`, `set`, `unset` | Read or change the server's settings, such as `server.longest_sound_seconds` |
| `edit workspace\|soundboard\|device ID`, `edit server` | Change one of them in your text editor |
| `token create`, `list`, `revoke` | Manage agent keys |
| `user list`, `user password` | Manage the web page's password |
| `guest enable`, `disable`, `status` | Allow or refuse agents without a key in the default workspace |
| `device list`, `device remove` | List this computer's speakers, or remove a browser |
| `voices` | List the Windows or macOS system voices |
| `provider`, `prepare` | Inspect a [speech engine](speech-engines.md) and install its voices or models |

Add `--help` to any command for its options.

## Changing server settings

```sh
agent-speak config set server.longest_sound_seconds 30
agent-speak edit soundboard build-alerts
```

A running server picks up changes made with `config set` and `edit` within a
few seconds, and checks them the same way the web page does.

`edit` opens the item in `$VISUAL` or `$EDITOR` and applies it when you save
and close:

- An empty file cancels.
- If something is wrong, the editor reopens with the errors listed and your
  text kept.
- If someone changed the same item meanwhile, the editor reopens on the
  current version.
- Secrets show as `<saved>`; leave them as they are to keep them.
- In a soundboard you can name a local sound file; it's checked and copied in.

Every server command takes `--data-dir` if the server uses a
[different data folder](server.md#where-settings-are-kept).
