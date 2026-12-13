# Security

## Reporting a problem

Please report security problems privately, through **Report a vulnerability**
on this repository's GitHub **Security** tab. Don't open a public issue.
Include the version (`agent-speak --version`), your platform, and the steps to
reproduce it. Fixes go into the latest release only.

## What Agent Speak protects

- **Agents can do only what you allow.** A workspace or profile decides
  whether agents may speak any text, which soundboards they may play, and
  which devices they may use. Agents can't play files from your disk, and
  status calls never return what was said or file paths.
- **Agents and browsers need their own credentials.** An agent's key works
  only for its workspaces; revoking it stops it at once. A phone added as a
  device can only listen; it can't change anything. Keys, passwords and
  session cookies are stored only as hashes and never written to logs.
- **The web page only accepts changes from itself.** Requests from other
  sites are refused, and pages can't be embedded in other sites.
- **Your data stays private on disk.** The data folder and its files are
  readable only by your user; Agent Speak refuses to start if they aren't.
- **History is off for spoken text** unless you turn it on for a workspace or in your profile.

## What it doesn't protect against

- **Anyone who can use your user account** can read Agent Speak's data and
  control it.
- **Speech engines are programs you choose to run.** They run with your
  permissions. An online engine receives every text that's spoken.
- **Profiles are trusted.** A profile in the current folder can come from a
  project you checked out; `agent-speak config validate` shows which files are
  loaded.
- **Plain HTTP isn't encrypted.** On a network, others can read what's sent,
  including passwords and what agents say. The audio itself is encrypted. Use
  a network you trust, a VPN, or a reverse proxy with HTTPS.
- **Without a password,** every browser that opens the page is signed in.
  That includes, in rare cases, a malicious web site you visit that tricks
  your browser into reaching the server. Set a password with
  `agent-speak user password` if that matters to you, and always before
  listening on a network.
- **Anonymous agents** (agents without a key) can use any workspace with
  **Anonymous agents** switched on. The default workspace has it on at first.
  Switch it off on **Workspaces**; `agent-speak guest disable` does it for the
  default workspace.
