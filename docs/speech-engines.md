# Speech engines

On Windows and macOS, Agent Speak can use the system voices with no extra
setup. It can also use these engines, which are separate programs:

| Engine | What it is |
| --- | --- |
| [`utterpipe-espeak-ng`](https://github.com/4piu/utterpipe-espeak-ng) | eSpeak NG: small, offline, robotic. The default on Linux |
| [`utterpipe-pocket-tts`](https://github.com/4piu/utterpipe-pocket-tts) | Pocket TTS: natural voices, offline, needs a model download |
| [`utterpipe-openai-http`](https://github.com/4piu/utterpipe-openai-http) | Any OpenAI-compatible speech service, local or online |

**As a server:** install, set up and update engines in **Settings ›
Engines**; each workspace picks its engine and voice in **Settings › Voice**.

**On your computer:** put the engine's program next to `agent-speak` or on
your `PATH`, and name it in your profile:

```toml
[tts]
provider = "utterpipe-espeak-ng"
```

Then `agent-speak prepare` installs the voices or models it needs, and
`agent-speak provider info` shows what it offers.
[Engine settings](provider-configuration.md) covers every setting.

`agent-speak voices` lists the Windows or macOS system voices. Apple and
Microsoft don't let other apps use their Siri or Narrator voices, so those
aren't listed.

An engine runs with your user's permissions, and an online service receives
every text that's spoken.
