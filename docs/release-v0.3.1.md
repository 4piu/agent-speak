Fixes for installing and getting started.

- **Linux:** the 0.3.0 build needed glibc 2.43 and didn't start on Ubuntu
  24.04 or most other distributions. This build runs on glibc 2.39 and later
  (Ubuntu 24.04, Debian 13, Fedora 40 or newer), like the speech engines.
- **Installer:**
  - On macOS and Linux it offers to put the install folder on your `PATH`.
  - It stops with the reason if the program can't start, instead of
    reporting success.
  - It checks an existing profile and says if it has a problem.
  - Its next steps match the README.
- **Profiles from 0.2:** Agent Speak now says the profile is from an older
  version and how to replace it, instead of naming the first field it
  doesn't know.
- **Setup guide:** "Connect an agent" counts as done once an agent has
  connected. "Without a key" shows the command to run.
- **First speech engine:** installing eSpeak NG from Settings now makes it
  the voice of every workspace whose OS default can't speak, so it speaks
  straight away.
- **Agents:** when no speech engine is set up, an agent is told the user can
  install one under Settings › Engines.
- **Settings › Engines:** a speech engine your profile uses from your `PATH`
  shows as "On this computer".
