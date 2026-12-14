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

## Arguments and results

Every tool takes an optional `workspace`: the ID of a workspace from
`get_audio_capabilities`. It counts only on the plain `/mcp` address; leave it
out for the default workspace. Arguments a tool doesn't know are refused.

### `get_audio_capabilities`

Takes only `workspace`. Returns:

| Field | What it holds |
| --- | --- |
| `tools` | The tools this agent can use here |
| `permissions.arbitrary_text` | Whether `speak_text` may speak any text |
| `audio_cues_available` | Whether there are sounds or phrases to play |
| `devices` | Each device that can play now: `id`, `name` and `tags` |
| `audio.formats` | The audio formats that can play |
| `playback` | Volume range and default (`minimum_gain`, `maximum_gain`, `default_gain`), `default_concurrency`, `allowed_concurrency`, `maximum_queue_items`, `maximum_mix_streams`, `maximum_audio_seconds`, and `status_retention_items`, how many finished items `get_playback_status` still knows |
| `tts` | Whether speech is on (`enabled`) and `maximum_characters` |
| `history_enabled` | Whether History keeps a record |
| `workspace` | On a server: the workspace this call acts in (`id`, `name`, `is_default`) |
| `workspaces` | On the plain `/mcp` address: the workspaces this agent may name |

Devices come and go, so agents should call it again rather than rely on an
old answer.

### `speak_text`

| Argument | |
| --- | --- |
| `text` | Required. Plain text, up to `maximum_characters`. SSML isn't read. |
| `device` | A device's `id` or `name`. Give this or `tag`. |
| `tag` | Plays on every listening device with this tag. Give this or `device`. |
| `gain` | Volume, from `minimum_gain` to `maximum_gain` (1 is 100%). Leave it out for the default. |
| `concurrency` | `enqueue`, `interrupt` or `mix`, if allowed. Leave it out for the default. |
| `utterance_options` | Engine settings, only those the profile lets agents change; see [What agents may change](provider-configuration.md#what-agents-may-change). Not taken when the workspace has its own voice. |

Returns `playback_id`, `status` (`accepted`) and `accepted_at`.

### `list_audio_cues`

Takes only `workspace`. Returns `audio_cues`, each with:

- `id`: what `play_audio_cue` takes;
- `kind`: `audio_file` or `speech`;
- `description`: on a server, the item's name; otherwise the description from
  the profile;
- `default_gain`: its volume when `gain` is left out.

### `play_audio_cue`

Takes `cue_id` (required, an `id` from `list_audio_cues`), and `device`,
`tag`, `gain` and `concurrency` as `speak_text` does. Returns the same as
`speak_text`.

### `get_playback_status`

Takes `playback_id` (required). Returns:

- `playback_id`;
- `status`: `accepted` (waiting), `playing`, `completed`, `interrupted`
  (stopped or cancelled) or `failed`;
- `terminal`: whether it has finished;
- `error_code`: `playback_unavailable`, when it failed.

### `cancel_playback`

Takes `playback_id` (required). Returns what `get_playback_status` returns,
plus `cancelled`: whether this call stopped it. Cancelling a finished item
changes nothing.

## When a call is refused

A refused call returns `error` with a `code`, a `message`, and `retryable`,
which says whether the same call may work later.

| Code | Why |
| --- | --- |
| `permission_denied` | The workspace or profile doesn't allow this, or there's nothing to play |
| `invalid_selector` | Neither or both of `device` and `tag` |
| `unknown_device` | No device has that ID, name or tag |
| `ambiguous_device` | More than one device has that name; use its ID |
| `nothing_listening` | No device with that name or tag can play now (retryable) |
| `text_empty`, `text_too_long` | The text is empty or over `maximum_characters` |
| `invalid_utterance_options` | A setting agents may not change, or a value the engine refuses |
| `voice_unavailable` | The workspace's engine isn't installed, or no engine is set up yet |
| `invalid_gain` | `gain` is outside the allowed range |
| `concurrency_not_allowed` | That `concurrency` isn't allowed |
| `unknown_audio_cue` | No sound or phrase with that ID |
| `invalid_playback_id`, `unknown_playback_id` | Not a playback ID, or not one this server knows (it may have been forgotten) |
| `unknown_workspace` | No such workspace, or the agent isn't in it |
| `workspace_pinned` | This address is for another workspace |
| `no_workspace` | The agent isn't in any workspace |
| `workspace_required` | The agent isn't in the default workspace; name one with `workspace` |
| `queue_full`, `request_not_accepted` | Too busy right now (retryable) |
| `playback_unavailable`, `output_unavailable` | Playback or the device's output isn't working (retryable) |
| `unsupported_audio`, `duration_unknown`, `audio_too_long`, `invalid_path` | The sound file can't be played, its length can't be read, it's longer than `maximum_audio_seconds`, or it can't be opened |
