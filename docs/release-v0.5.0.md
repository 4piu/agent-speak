A web page in seven languages, workspaces in one menu, and listening that
carries across pages.

- **Languages:** the web page speaks English, Arabic, Chinese (Simplified),
  French, Japanese, Russian and Spanish. It follows your browser's language;
  the language button beside the theme button, or **Settings › Appearance**,
  picks another for this browser. Arabic pages run right to left.
- **Listen page first:** the server's address opens the listen page, which
  plays speech in this browser. Its gear opens the rest, and **Activity**
  moved to `/activity`. Listening carries on while you move between pages,
  and the headphones button shows a green dot while this browser listens.
- **Listening card:** one card shows what plays in this browser, who said it
  and where else it plays, with bars that follow the speech. The same card
  sits on **Activity**.
- **Workspaces:** a menu beside the logo switches workspace and replaces the
  Workspaces tab. Each workspace has its own **Activity**, **Devices**,
  **Agents**, **Sounds** and **Settings**, and its own address under
  `/w/<id>`; the default workspace keeps the plain address.
- **Default order:** on **Devices**, drag devices into the order agents use
  when they name none. Agents can also name several devices or tags in
  order, and play on the first that can or, with `reach: "all"`, on every
  one. See [Agent tools](https://github.com/4piu/agent-speak/blob/master/docs/agent-tools.md).
- **Stop all** stops what's playing and clears what's waiting; **Skip** is
  gone.
- **Soundboards:** a workspace plays the boards assigned to it; the separate
  soundboard switch is gone. Upgrading clears the boards of a workspace that
  had it off, so nothing new becomes playable. **Play** previews an item in
  your browser, not on your devices.
- **Uploads:** upload several files or a folder at once. WAV files with
  ADPCM or MP3 audio, common among older Windows sounds, now work, and a
  refused file says why. Boards with more than 25 items show them a page at
  a time.
- **Limit text length off** now means no workspace limit: agents may send as
  much as the speech engine accepts.
- **Pocket TTS:** a model or voice download can be stopped.
- **Volume:** the built-in default volume is 100%.
- **Phones:** swipe sideways to move between tabs; pull-to-refresh is off,
  since a reload stops the sound.
- **Switching off This computer's speakers or Browsers and phones** asks
  first, then takes those devices out of every workspace.
- **Docs:** new screenshots, a page for each agent tool's arguments and
  refusals, and engine settings in plain words.
