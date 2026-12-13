# What agents can do

Agents use these tools:

| Tool | What it does |
| --- | --- |
| `get_audio_capabilities` | Lists the devices, tags and limits the agent may use |
| `speak_text` | Speaks a text, if the workspace or profile allows it |
| `list_audio_cues`, `play_audio_cue` | Lists and plays sounds and phrases by name, if there are any |
| `get_playback_status` | Says whether an item is waiting, playing, done, stopped or failed |
| `cancel_playback` | Stops one item |

Each call names a device or a tag. A tag plays on every listening device that
carries it.

Each device has its own queue. A new item can wait its turn (`enqueue`), stop
what's playing (`interrupt`), or play alongside it (`mix`), if allowed. A call
returns as soon as the item is queued; *completed* means it finished playing,
not that someone heard it.

Agents never get file paths or spoken text back from status calls. They can't
play files from your disk; they play only the sounds you uploaded or listed.

## Workspaces

As a server, each [workspace](server.md#the-pages) has its own address for
agents, ending in `/mcp/w/` and the workspace's ID; the default workspace is
also at `/mcp`. An agent connected to the plain `/mcp` address can name one
of its workspaces in each call. An agent only reaches workspaces it was
added to.
