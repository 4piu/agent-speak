# Background audio playback in mobile browsers

Status: research notes for the planned server mode, in which a phone browser
is an Agent Speak playback endpoint. **This is not a shipped feature.** The
notes record what was measured and what browser source code says, so the
implementation doesn't have to rediscover it.

The requirement: a page in a phone browser keeps playing agent speech while
the screen is locked or another app is in front. Utterances are short and
can be minutes apart.

Tested on 2026-11-29 with iOS Safari and Microsoft Edge for Android, versions
current at the time, over a LAN with plain HTTP. The prototype used receive-
only WebRTC through [str0m](https://github.com/algesten/str0m), with Opus.
Chromium references are pinned to commit
[`a3d74fd3`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059)
(`main`, 2026-11-29).

## Summary

| Platform | What works |
| --- | --- |
| iOS Safari | Receive-only WebRTC, played through an `<audio>` element. It kept playing for over 30 minutes with Safari in the background and the screen locked. iOS shows a lock-screen player card, and playback stops if the user swipes the card away. |
| Android (Chromium) | Receive-only WebRTC **plus an "audible anchor":** a looping `<audio>` element playing noise generated in the page, at −66 dBFS. It held for 23 minutes locked, every utterance played, and the noise was inaudible. Without the anchor, the page is frozen within about 90 s. |

Approaches that were rejected:

- **Event-triggered clips** (Server-Sent Events plus `audio.play()` per
  utterance) break in the background. Android Chrome dropped the event
  connection after about 35 s, and iOS suspends page JavaScript.
- **Progressive HTTP streams** (`<audio src="/stream">`, endless) keep
  playing in the background. But in Chromium their delay is tied to bitrate
  (see below), so low delay costs a lot of mobile data.

## Chromium on Android: why WebRTC audio stops in the background

There are two separate mechanisms, and both have to be dealt with.

### 1. WebRTC playback gets no media notification

- A media element playing a `MediaStream` (`srcObject`) is backed by
  `WebMediaPlayerMS`. That player always reports
  `MediaContentType::kOneShot`
  ([`web_media_player_ms.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/third_party/blink/renderer/modules/mediastream/web_media_player_ms.cc)).
- A media session that has only one-shot players isn't controllable
  ([`media_session_impl.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/content/browser/media/session/media_session_impl.cc),
  `IsControllable`, `HasOnlyOneShotPlayers`).
- Android hides the media notification for a session that isn't controllable
  ([`MediaSessionHelper.java`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/components/browser_ui/media/android/java/src/org/chromium/components/browser_ui/media/MediaSessionHelper.java)).
  Without a notification there is no playback foreground service.
- This is intentional: WebRTC pages are assumed to be calls that capture the
  microphone ([codereview 2428353005](https://codereview.chromium.org/2428353005)).
  Microphone capture brings its own foreground service. A receive-only page
  gets neither.

A normal media element with a URL source, including a `blob:` URL, uses
`WebMediaPlayerImpl`. Its content type comes from the duration: **zero
(unknown) or longer than 5 s is `kPersistent`**, otherwise `kTransient`
([`media_content_type.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/media/base/media_content_type.cc)).
A persistent player makes the session controllable, so it gets a
notification. **The anchor clip must therefore be longer than 5 s** (the
prototype uses 10 s, looped).

### 2. A hidden page is frozen 90 s after its last audible output

This is Blink's `kStopInBackground` freezing, and freezing pauses the
page's media elements. With only the notification fixed (a silent anchor), the
connection survived in the background but the page froze. On wake, both
elements were paused, and the utterances in between were never played.

What counts as audible:

- The audio service measures each output stream's **mean power** (RMS²), with
  an exponential moving average over about 10 ms
  ([`output_controller.h`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/services/audio/output_controller.h),
  [`audio_power_monitor.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/media/base/audio_power_monitor.cc)).
- It's polled 15 times a second. A stream is audible when the power is at
  least **−72.25 dBFS**, and it stays audible through dips shorter than 100 ms
  ([`output_stream.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/services/audio/output_stream.cc),
  `AudibilityHelperImpl`).
- The page is audible if any of its streams is (`WebContentsImpl::
  OnAudioStateChanged`).
- After the page goes silent, Blink treats it as "recently audible" for
  **30 s** (`kRecentAudioDelay`). A hidden page is frozen at **max(time
  hidden, end of recently audible) + 60 s**
  ([`page_scheduler_impl.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/third_party/blink/renderer/platform/scheduler/main_thread/page_scheduler_impl.cc),
  `UpdateFrozenState`).

So **a hidden page freezes 90 s after its last output at or above −72.25
dBFS.** The prototype's telemetry matched this to the second: the last speech
ended at 08:40:55, and the page froze at 08:42:24.

−72.25 dBFS of mean power is an RMS of about 8 steps in 16-bit audio, far
below what anyone can hear. Uniform noise of amplitude A has an RMS of A/√3,
so −66 dBFS is amplitude ±28 in 16-bit. That gives a 6 dB margin over the
threshold. A margin of 1 dB (−71 dBFS) is too thin to rely on.

Edge for Android was tested. Chrome for Android runs the same Chromium code
and is expected to behave the same, but it hasn't been tested yet.

### What the listener page does on Android

1. In the user's tap, start the WebRTC `<audio>` element **and** the anchor
   element: a looping, page-generated WAV `blob:` of 10 s, carrying noise at
   −66 dBFS. It needs no network data.
2. Set Media Session metadata, and Play and Pause handlers that act on both
   elements.
3. On `resume` and on `visibilitychange` to visible, call `play()` on any
   element that is paused.
4. Don't rely on page JavaScript for delivery: audio arrives over WebRTC,
   whose network side keeps running even while the page is frozen.

## Chromium: progressive streams lag by one 32 KB block

For an `<audio src>` HTTP stream, Chromium exposes network data to the
demuxer only in whole **32 KB blocks** (`kBlockSizeShift = 15` in
[`url_index.cc`](https://chromium.googlesource.com/chromium/src/+/a3d74fd30fd89eb0806dbdfa84377f86afe3e059/third_party/blink/renderer/platform/media/url_index.cc),
`ResourceMultiBufferDataProvider::Available`). A partly filled block is
invisible to the player, so delay ≈ 1 s + 32 KB ÷ data rate, whatever the
codec. Measured in headless Chromium:

| Stream | Data rate | Delay |
| --- | --- | --- |
| Opus VBR + DTX (near-silent) | ~4 kbps idle | 27 s or more, growing |
| Opus 16 kbps CBR | 28 kbps | 14 s |
| Opus 32 kbps CBR | 44 kbps | 7.7 s |
| MP3 48 kbps CBR | 49 kbps | 5.7 s |
| Opus 64 kbps CBR | 76 kbps | 4.1 s |

- Padding the container headers doesn't help, because the headers are skipped
  first.
- Padding the audio packets acts exactly like a higher bitrate.

WebRTC avoids all of this.

## WebRTC server notes

- **Don't tear down a session at the first ICE `Disconnected`.** str0m's
  ICE-lite agent reports it after 15 s without a browser check, and recovers
  if checks resume, for example when a throttled tab wakes. The prototype
  waits 120 s before closing.
- **Keep your own liveness check** (time since the last packet from the
  browser) as well as the ICE state. In one case, a closed tab wasn't
  reported as disconnected.
- Receive-only WebRTC worked over plain HTTP on both phones. Only microphone
  and camera capture require a secure context.
- Data use: Opus 24 kbps VBR with DTX, without sending DTX frames, averaged
  about 3 kbps (about 1.5 MB/hour) including speech.

## Test method

The prototype page queued its own telemetry in `localStorage` and posted it
whenever it could run. The server logged it with the phone's timestamps.
That's what made the freezing visible:

- page lifecycle (`freeze`, `resume`), visibility and timer gaps;
- media element events, including a separate log of the anchor element;
- `RTCPeerConnection` state changes;
- `getStats()` every 15 s. **`totalAudioEnergy` shows whether received audio
  was actually played.** Packet counts only show that it arrived.

Still open: recovery after interruptions (calls, other media apps),
battery cost of continuous playback, and Chrome for Android.
