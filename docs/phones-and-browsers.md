# Phones and browsers

When Agent Speak runs as a server with its web page (`serve --web`), any
browser can be a speaker: a phone, a tablet, or another computer. Agents send
speech to it by its name or by a tag, like any other device.

## Add a phone

Pick one of these:

- **On the phone:** open the server's address followed by `/listen`, sign
  in if you set a password, name the device and tap **Listen**.
- **From a screen that's already signed in:** on **Devices**, choose **Add
  device › Connect device…**, then scan the code with the phone's camera. No
  camera? Choose
  **Use a code** on the phone and type the code instead. A code works once,
  for 10 minutes.

Give the device a name; agents use it to address the device. Then tap
**Listen**. Keep the tab open; you can lock the phone and use other apps.

The phone keeps its place as a device even if you sign out. To stop it for
good, click it on **Devices** and choose **Remove device**, or use
`agent-speak device remove`.

Browsers that work: Safari and every other browser on iPhone and iPad, and
Chrome and Edge on Android. Desktop browsers work too, as long as the tab
stays open.

## Status

**Devices** shows each device's status:

| Status | Meaning |
| --- | --- |
| Playing | Speech is playing there now. |
| Ready | Listening and waiting for speech. |
| Paused | Paused on the device (for example from the lock screen), or the browser stopped the sound, often because another app took it over. Speech sent now is not heard. |
| Offline | The page isn't connected: the tab was closed, or the phone is out of reach. |
| Off | It's switched off, or **Browsers and phones** is off in **Settings › Devices**. Agents can't use it. |

Speech an agent sends while the device is paused or offline isn't played later.
It's listed in **History** (on **Activity**, choose **See all**), under
*Didn't play*.

## Keeping it playing

To keep a locked phone playing, the page plays a very quiet noise you can't
hear. It uses no network data. On iPhone, the lock screen shows a player for
Agent Speak; it shows the device name, never what's being said.

Some things still stop the sound:

- **A call, music or another app taking over the sound.** On iPhone the page
  shows *Paused by your phone*: tap **Resume**. Android usually resumes by
  itself.
- **Pausing from the lock screen or Control Center.** Press play there, or
  open the tab.
- **Closing the tab, or the browser closing it** to save memory. Open the
  address again; the phone is still a device and connects by itself.

A short loss of network doesn't need anything from you: the page reconnects
on its own.

## If it stops playing

1. Open the tab on the phone. If it shows **Resume** or **Listen**, tap it.
2. Check **Devices** on the server: an *Off* device needs switching on.
   Switching **Browsers and phones** off in **Settings › Devices** also takes
   every browser out of its workspaces; add them back after switching it on.
3. If the phone shows *Connecting* for a long time, the audio ports may be
   blocked. Browsers receive audio on a UDP port (by default the same number as
   the web port) and fall back to the next TCP port. Open both in the
   server's firewall. If the phone reaches the server through an address the
   server doesn't have (port forwarding, NAT), start it with
   `--webrtc-address` and that address.
4. On **Devices**, click the device: its connection line says whether it uses the TCP
   backup route. On the phone, **Settings › Diagnostics** shows recent
   events.

## Privacy

- The phone's page shows what's being said only while it plays, and only if
  **Show what's said** is on. It never appears on the lock screen.
- History keeps what was said only in workspaces where you turned that on.
- Over plain HTTP, the audio is encrypted but the page and its contents are
  not; see [Reaching it from other machines](server.md#reaching-it-from-other-machines).
