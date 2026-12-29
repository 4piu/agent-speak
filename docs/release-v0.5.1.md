Fixes for listening in the browser and for new workspaces.

- **Listening:**
  - Closing a tab that was listening, without pressing Stop first, now shows
    that browser as Offline on Devices straight away. Before, it could stay
    at "Ready", for example in Edge on Android. If the browser closes the tab
    without warning, it shows Offline within about 15 seconds.
  - Switching workspace from the menu no longer pauses listening in that
    browser.
- **New workspaces:** a new workspace starts with the voice of the workspace
  it was made from. If that voice can't speak, it uses an installed speech
  engine instead.
- **Can't speak:** when agents can't speak in a workspace, Activity says
  "Agents can't speak in this workspace" with a link to Choose a voice, and
  Settings › Voice shows "Can't speak". Settings › Voice also shows the
  workspace's engine when that engine isn't installed, instead of leaving
  Engine empty.
- **Agents:** when a workspace has no voice that can speak but a speech
  engine is installed, an agent is told to choose a voice under the
  workspace's Settings › Voice.
