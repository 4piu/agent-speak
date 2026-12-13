# Engine settings

This page covers choosing and setting up a speech engine in a profile, the
settings file used when Agent Speak runs on your computer. Speech engines are
separate programs that speak the
[UtterPipe](https://github.com/4piu/utterpipe) protocol; their settings live
under `[tts]` and are called provider settings there. With the web page
(`serve --web`), install engines in **Settings › Engines** and choose them per
workspace instead.

## Choose an engine

Put the engine's program name in `tts.provider`, without `.exe` on Windows:

```toml
[tts]
enabled = true
provider = "utterpipe-openai-http"
maximum_characters = 500
agent_utterance_options = ["instructions", "speed"]
audio_deliveries = [
  { mode = "incremental", format = "audio/ogg;codecs=opus" },
  { mode = "complete", format = "audio/wav;codec=pcm_s16le" },
]

# Set once, when the engine starts.
[tts.provider_options]
base_url = "https://api.openai.com/v1"
transport = "remote_https"
api_key = "replace-with-service-api-key"
model = "gpt-4o-mini-tts"

# Sent with every piece of speech; agents may change the ones you allow.
[tts.utterance_options]
voice = "coral"
speed = 1.0
instructions = "Speak clearly and naturally."
```

Agent Speak looks for the program in two places, in order:

1. the folder that holds `agent-speak`;
2. each folder on your `PATH`.

It uses the first one it finds, starts it directly (never through a shell),
and checks that the engine reports the name you asked for. Nothing is
installed or remembered: the search runs again each time.

Choosing an engine lets that program run as your user. The name check catches
mistakes; it doesn't prove who made the program.

## Settings fixed at start

`provider_options` holds the engine's own settings, sent once when the engine
starts: its address, key, model, threads or cache, and anything else that's
slow to change. They stay fixed while it runs.

Agent Speak passes the table on as it is, without interpreting the names.
Dates and times, and whole numbers too large to send exactly, are refused. The
engine checks the values itself when it starts.

Keys and passwords here are stored in the profile as plain text. Agent Speak
never prints them and sends them only to the engine, but keep the file private
and out of source control.

Each engine lists its own settings:

- [eSpeak NG settings](https://github.com/4piu/utterpipe-espeak-ng#agent-speak-configuration)
- [Pocket TTS settings](https://github.com/4piu/utterpipe-pocket-tts#provider-options)
- [OpenAI-compatible settings](https://github.com/4piu/utterpipe-openai-http#configuration)

## Settings for each piece of speech

`utterance_options` is sent with every piece of speech, so it suits quick
choices such as voice, speed, pitch, style or seed, for engines that accept
them per request. The engine says which ones it accepts; `serve` refuses to
start if a value here isn't one of them.

A name can't appear in both tables, so each setting has one place.

## What agents may change

`agent_utterance_options` lists the per-speech settings an agent may set on a
`speak_text` call:

```toml
[tts]
enabled = true
provider = "utterpipe-espeak-ng"
maximum_characters = 300
agent_utterance_options = ["rate_wpm", "pitch"]

[tts.utterance_options]
voice = "default"
rate_wpm = 175
pitch = 50
```

When `serve` starts, it asks the engine which settings it accepts. Every name
in the list must be one of them. Agents then see those settings, with the
engine's descriptions, limits and defaults, in `speak_text`.

An agent may use any value the engine allows for a listed setting. Agent
Speak checks the value before accepting the speech, and it replaces your
`utterance_options` value for that one piece of speech only. An agent can't
change anything else: not other settings, keys, addresses, installed voices
or the audio format.

With no list, agents can't change any engine setting. After you update an
engine, its settings are read again the next time `serve` starts. If the
engine restarts while the server is running and then reports different
settings, Agent Speak stops using it rather than guess.

## Voices, models and other downloads

An engine may offer lists of things to install, such as voices or models.

```text
agent-speak provider info
agent-speak provider catalog --catalog voices
agent-speak provider catalog --catalog voices --scope available --refresh
agent-speak prepare
agent-speak provider import --kind voice --source /absolute/reference.wav --id my-voice --consent-confirmed
agent-speak provider remove --artifact voice:my-voice
```

These commands use your profiles as `serve` would. Add `--config
/full/path/to/profile.toml` to use one profile file only.

- `provider info` shows which lists the engine has and what it can import.
- Lists are read from what's already on your computer unless you add
  `--refresh`.
- A list entry may suggest settings to use it. Agent Speak shows them but
  never changes your profile.
- `prepare` and `provider remove` show what they'll do and ask before doing
  it. `--yes` skips the question but never accepts a license: each license
  needs its own `--accept-license <ID>`.
- `provider import` needs a full path to a file, a kind the engine accepts,
  and `--consent-confirmed`.

Nothing is downloaded or removed when `serve` starts or when an agent calls
a tool.

## Environment variables

Engines start with an almost empty environment. Agent Speak passes these when
they're set:

```text
HOME USERPROFILE LOCALAPPDATA TMPDIR TEMP TMP LANG LC_ALL
SSL_CERT_FILE SSL_CERT_DIR SYSTEMROOT WINDIR
```

If an engine's own documentation asks for another variable, name it (the
name only, never the value):

```toml
[tts]
provider_environment = ["LOCAL_ENGINE_TOKEN"]
```

Agent Speak then passes that variable from the environment it was started
in, and refuses to start if it isn't set. This limits what engines see by
accident; it isn't a sandbox. `.env` files aren't read. The OpenAI-compatible
engine's `api_key` is an ordinary setting and doesn't need this.

## Where engines keep their files

Each engine gets its own data and cache folders:

| System | Data | Cache |
| --- | --- | --- |
| Windows | `%LOCALAPPDATA%\UtterPipe\providers\<engine>\data` | `%LOCALAPPDATA%\UtterPipe\providers\<engine>\cache` |
| macOS | `~/Library/Application Support/UtterPipe/providers/<engine>/data` | `~/Library/Caches/UtterPipe/providers/<engine>` |
| Linux | `${XDG_DATA_HOME:-~/.local/share}/utterpipe/providers/<engine>` | `${XDG_CACHE_HOME:-~/.cache}/utterpipe/providers/<engine>` |

`<engine>` is the program name without `utterpipe-`, such as `pocket-tts`.

## While the server runs

`serve` starts the engine once and keeps it for all speech, stops it with the
server, and restarts it once if it crashes. The commands above start their
own short-lived copy, so an engine may run more than once at the same time.

Agent Speak can play WAV, raw PCM, MP3 and Ogg Opus, delivered whole or as it
is spoken. `tts.audio_deliveries` picks which of those to offer and in what
order; without it, Agent Speak uses its own order. Of those, it uses one the
engine also supports.
