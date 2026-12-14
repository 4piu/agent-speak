//! The server's data directory and SQLite store.
//!
//! Holds identities and credentials: users, workspaces, agent tokens,
//! devices and their tags, sign-in sessions, setup codes, and an append-only
//! audit log. Settings
//! edited in the web UI live in a separate TOML layer, not here.
//!
//! Secrets are never stored: only their SHA-256. All access to owned rows goes
//! through [`UserScope`] and [`WorkspaceScope`], so filtering by owner happens
//! in this one layer rather than in each handler.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use thiserror::Error;

mod policy;
pub use policy::{
    DevicePlayback, NewItem, SoundItem, SoundKind, Soundboard, WorkspacePolicy, check_default_order,
};

const DATABASE_FILE: &str = "agent-speak.db";

/// Prefixes make leaked secrets greppable and matchable by secret scanners.
pub const AGENT_TOKEN_PREFIX: &str = "ask_agent_";
pub const DEVICE_CREDENTIAL_PREFIX: &str = "ask_device_";
pub const SESSION_PREFIX: &str = "ask_session_";

/// The workspace every user has.
pub const DEFAULT_WORKSPACE: &str = "default";

/// The user first run creates.
pub const OWNER_NAME: &str = "admin";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("data directory {path}: {message}")]
    DataDirectory { path: PathBuf, message: String },
    #[error("data directory: {0}")]
    Io(#[from] io::Error),
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error(
        "the database was written by a newer Agent Speak (schema {found}, this build knows {known})"
    )]
    NewerSchema { found: i64, known: i64 },
    #[error("{0} not found")]
    NotFound(String),
    #[error("{0} already exists")]
    AlreadyExists(String),
    #[error(
        "`{0}` isn't a valid name: use letters, digits, `.`, `_` or `-`, starting with a letter or digit (at most 64)"
    )]
    InvalidName(String),
    #[error("a display name is 1 to 64 characters, with no control characters")]
    InvalidLabel,
    #[error(
        "`{0}` isn't a valid workspace ID: lowercase letters, digits and single hyphens, starting with a letter, at most 32"
    )]
    InvalidSlug(String),
    #[error("{0}")]
    Refused(String),
}

/// Setup codes: 10 characters of Crockford base32 (50 bits), shown as
/// `XXXXX-XXXXX`, valid for 10 minutes and once.
pub const SETUP_CODE_LIFETIME: i64 = 10 * 60;
const SETUP_CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn check_name(name: &str) -> Result<()> {
    if crate::config::valid_entry_id(name) {
        Ok(())
    } else {
        Err(StoreError::InvalidName(name.to_owned()))
    }
}

/// A display name, trimmed: 1 to 64 characters, no control characters.
pub fn clean_label(label: &str) -> Result<String> {
    let label = label.trim();
    let count = label.chars().count();
    if (1..=64).contains(&count) && !label.chars().any(char::is_control) {
        Ok(label.to_owned())
    } else {
        Err(StoreError::InvalidLabel)
    }
}

/// Workspace IDs that stay free for URL paths.
const RESERVED_SLUGS: &[&str] = &["w", "api", "admin"];

/// A workspace ID: `[a-z][a-z0-9-]{0,31}`, no trailing or double hyphen,
/// not reserved.
pub fn valid_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && !slug.ends_with('-')
        && !slug.contains("--")
        && !RESERVED_SLUGS.contains(&slug)
}

/// A slug suggested from a display name: "Blog site" becomes `blog-site`.
pub fn slug_from(name: &str) -> String {
    let mut slug = String::new();
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '-')
        .chars()
        .take(32)
        .collect();
    let slug = slug.trim_end_matches('-').to_owned();
    // A reserved word is kept: taking the next free slug suffixes it.
    if valid_slug(&slug) || RESERVED_SLUGS.contains(&slug.as_str()) {
        slug
    } else {
        "workspace".to_owned()
    }
}

/// A typed setup code, as stored: case and separators don't matter, and
/// the letters people confuse with digits read as those digits.
pub fn normalize_setup_code(typed: &str) -> String {
    typed
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| match character.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect()
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// The platform's per-user data location, like the providers' directories:
/// `$XDG_DATA_HOME/agent-speak/server`, `~/Library/Application Support/Agent
/// Speak/server`, or `%LOCALAPPDATA%\Agent Speak\server`.
pub fn default_data_dir() -> Result<PathBuf> {
    let missing = |name: &str| StoreError::DataDirectory {
        path: PathBuf::new(),
        message: format!("{name} is not set; pass --data-dir"),
    };
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").ok_or_else(|| missing("LOCALAPPDATA"))?;
        Ok(PathBuf::from(base).join("Agent Speak").join("server"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").ok_or_else(|| missing("HOME"))?;
        Ok(PathBuf::from(home).join("Library/Application Support/Agent Speak/server"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let data = match std::env::var_os("XDG_DATA_HOME") {
            Some(data) => PathBuf::from(data),
            None => PathBuf::from(std::env::var_os("HOME").ok_or_else(|| missing("HOME"))?)
                .join(".local/share"),
        };
        Ok(data.join("agent-speak").join("server"))
    }
}

/// Create the data directory if it's missing, then check it fails closed:
/// a real directory (not a symlink), owned by this user, with no group or
/// other access, and every file in it private too. An existing directory with
/// loose permissions is refused, not silently fixed.
pub fn prepare_data_dir(path: &Path) -> Result<PathBuf> {
    let refuse = |message: String| StoreError::DataDirectory {
        path: path.to_owned(),
        message,
    };
    if !path.is_absolute() {
        return Err(refuse("must be an absolute path".into()));
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            create_private_dir(path)?;
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(refuse("is a symbolic link; use the real directory".into()));
    }
    if !metadata.is_dir() {
        return Err(refuse("is not a directory".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: geteuid has no preconditions and can't fail.
        let me = unsafe { libc::geteuid() };
        if metadata.uid() != me {
            return Err(refuse(format!(
                "is owned by uid {}, not this user (uid {me})",
                metadata.uid()
            )));
        }
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(refuse(format!(
                "has mode {mode:03o}; run `chmod 700` on it"
            )));
        }
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.file_type().is_symlink() {
                return Err(refuse(format!(
                    "contains a symbolic link: {}",
                    entry.file_name().to_string_lossy()
                )));
            }
            let mode = metadata.permissions().mode() & 0o777;
            if metadata.uid() != me || mode & 0o077 != 0 {
                return Err(refuse(format!(
                    "{} isn't private (mode {mode:03o}); run `chmod {}` on it",
                    entry.file_name().to_string_lossy(),
                    if metadata.is_dir() { "700" } else { "600" }
                )));
            }
        }
    }
    Ok(path.to_owned())
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

/// Create the database file before SQLite does, so it starts out `0600`.
/// SQLite gives its `-wal` and `-shm` files the database file's mode.
fn create_private_file(path: &Path) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Each step brings the schema from version `index` to `index + 1`. Steps are
/// only ever appended; a released step never changes.
const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE,
    password_hash TEXT,
    is_admin      INTEGER NOT NULL DEFAULT 0 CHECK (is_admin IN (0, 1)),
    created_at    INTEGER NOT NULL
);

CREATE TABLE workspaces (
    id         INTEGER PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    -- Agents without a token act as this workspace's guest. At most one
    -- workspace takes guests, so a tokenless request has
    -- exactly one place to go.
    guest_agents INTEGER NOT NULL DEFAULT 0 CHECK (guest_agents IN (0, 1)),
    created_at INTEGER NOT NULL,
    UNIQUE (user_id, name),
    UNIQUE (id, user_id)
);
CREATE UNIQUE INDEX workspaces_one_guest ON workspaces (guest_agents) WHERE guest_agents = 1;

-- The device names and tags a workspace's agents may use. No rows means all
-- of the user's devices.
CREATE TABLE workspace_selectors (
    workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL CHECK (kind IN ('device', 'tag')),
    value        TEXT NOT NULL,
    PRIMARY KEY (workspace_id, kind, value)
);

-- A token belongs to one workspace; the composite key keeps its user and
-- workspace consistent.
CREATE TABLE agent_tokens (
    id             INTEGER PRIMARY KEY,
    user_id        INTEGER NOT NULL,
    workspace_id   INTEGER NOT NULL,
    name           TEXT NOT NULL,
    secret_hash    BLOB NOT NULL UNIQUE,
    created_at     INTEGER NOT NULL,
    last_used_at   INTEGER,
    last_used_from TEXT,
    revoked_at     INTEGER,
    FOREIGN KEY (workspace_id, user_id) REFERENCES workspaces(id, user_id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX agent_tokens_live_name ON agent_tokens (workspace_id, name) WHERE revoked_at IS NULL;

-- Browser devices belong to a user and hold a listen-only credential. Server
-- outputs belong to the installation, are assigned to a user, and are known
-- by a stable hardware ID.
CREATE TABLE devices (
    id              INTEGER PRIMARY KEY,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('browser', 'server')),
    name            TEXT NOT NULL,
    credential_hash BLOB UNIQUE,
    hardware_id     TEXT UNIQUE,
    enabled         INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    hidden          INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1)),
    created_at      INTEGER NOT NULL,
    last_seen_at    INTEGER,
    UNIQUE (user_id, name),
    CHECK ((kind = 'browser' AND credential_hash IS NOT NULL AND hardware_id IS NULL)
        OR (kind = 'server' AND hardware_id IS NOT NULL AND credential_hash IS NULL))
);

CREATE TABLE device_tags (
    device_id INTEGER NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    tag       TEXT NOT NULL,
    PRIMARY KEY (device_id, tag)
);

CREATE TABLE sessions (
    id_hash      BLOB PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL
);

CREATE TABLE setup_codes (
    code_hash  BLOB PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at    INTEGER
);

-- Append-only: no foreign keys, so entries outlive what they describe.
CREATE TABLE audit_log (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    user_id      INTEGER,
    workspace_id INTEGER,
    actor        TEXT NOT NULL,
    action       TEXT NOT NULL,
    detail       TEXT NOT NULL DEFAULT ''
);
CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log
BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END;
CREATE TRIGGER audit_log_no_delete BEFORE DELETE ON audit_log
BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END;
"#,
    // Display names (2026-11-30): agents address a device by its ID (`name`)
    // or this; renaming it never breaks them.
    r#"
ALTER TABLE devices ADD COLUMN label TEXT
    CHECK (label IS NULL OR length(label) BETWEEN 1 AND 64);
"#,
    // Workspaces are boundaries: `name` is the
    // fixed slug, unique on the server, `label` the display name. Agent
    // tokens and devices belong to the user and are assigned to workspaces;
    // any number of workspaces may take guests. The selector lists become
    // device assignments.
    r#"
ALTER TABLE workspaces ADD COLUMN label TEXT
    CHECK (label IS NULL OR length(label) BETWEEN 1 AND 64);
ALTER TABLE workspaces ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0
    CHECK (is_default IN (0, 1));
UPDATE workspaces SET is_default = 1, label = 'Default' WHERE name = 'default';
DROP INDEX workspaces_one_guest;
CREATE UNIQUE INDEX workspaces_slug ON workspaces (name);
CREATE UNIQUE INDEX workspaces_one_default ON workspaces (user_id) WHERE is_default = 1;

CREATE TEMP TABLE token_workspace AS SELECT id, workspace_id FROM agent_tokens;
CREATE TABLE agent_tokens_v3 (
    id             INTEGER PRIMARY KEY,
    user_id        INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    secret_hash    BLOB NOT NULL UNIQUE,
    created_at     INTEGER NOT NULL,
    last_used_at   INTEGER,
    last_used_from TEXT,
    revoked_at     INTEGER,
    -- Set by "Limit access to": the token's only workspace, and its connect
    -- command names it.
    limited_to     INTEGER REFERENCES workspaces(id) ON DELETE SET NULL
);
INSERT INTO agent_tokens_v3
    (id, user_id, name, secret_hash, created_at, last_used_at, last_used_from, revoked_at)
    SELECT id, user_id, name, secret_hash, created_at, last_used_at, last_used_from, revoked_at
    FROM agent_tokens;
DROP TABLE agent_tokens;
ALTER TABLE agent_tokens_v3 RENAME TO agent_tokens;
CREATE UNIQUE INDEX agent_tokens_live_name ON agent_tokens (user_id, name) WHERE revoked_at IS NULL;

-- Both sides belong to the same user; the store checks it on insert.
CREATE TABLE agent_workspaces (
    token_id     INTEGER NOT NULL REFERENCES agent_tokens(id) ON DELETE CASCADE,
    workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    PRIMARY KEY (token_id, workspace_id)
);
INSERT INTO agent_workspaces (token_id, workspace_id) SELECT id, workspace_id FROM token_workspace;
DROP TABLE token_workspace;

CREATE TABLE device_workspaces (
    device_id    INTEGER NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    PRIMARY KEY (device_id, workspace_id)
);
INSERT INTO device_workspaces (device_id, workspace_id)
    SELECT d.id, w.id FROM devices d JOIN workspaces w ON w.user_id = d.user_id
    WHERE NOT EXISTS (SELECT 1 FROM workspace_selectors s WHERE s.workspace_id = w.id)
       OR EXISTS (SELECT 1 FROM workspace_selectors s
                  WHERE s.workspace_id = w.id AND s.kind = 'device' AND s.value = d.name)
       OR EXISTS (SELECT 1 FROM workspace_selectors s JOIN device_tags t ON t.tag = s.value
                  WHERE s.workspace_id = w.id AND s.kind = 'tag' AND t.device_id = d.id);
DROP TABLE workspace_selectors;
"#,
    // 4: history per workspace: keep speech text, and
    // for how long; off keeps who, when and where for a day.
    r#"
ALTER TABLE workspaces ADD COLUMN keep_text INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workspaces ADD COLUMN retention_seconds INTEGER NOT NULL DEFAULT 86400;
"#,
    // 5: a voice per workspace: an installed engine and one
    // of its voices; none speaks with the profile file's engine.
    r#"
ALTER TABLE workspaces ADD COLUMN voice_engine TEXT;
ALTER TABLE workspaces ADD COLUMN voice_id TEXT;
"#,
    // 6: which browser a sign-in is ("Firefox on Linux"), for Settings ›
    // Account's signed-in list.
    r#"
ALTER TABLE sessions ADD COLUMN browser TEXT;
"#,
    // 7: one store: server settings, what a workspace's
    // agents may play and how loud, each device's playback, soundboards.
    r#"
CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

ALTER TABLE workspaces ADD COLUMN allow_text INTEGER NOT NULL DEFAULT 1 CHECK (allow_text IN (0, 1));
ALTER TABLE workspaces ADD COLUMN allow_boards INTEGER NOT NULL DEFAULT 1 CHECK (allow_boards IN (0, 1));
ALTER TABLE workspaces ADD COLUMN maximum_characters INTEGER;
ALTER TABLE workspaces ADD COLUMN default_gain REAL;
ALTER TABLE workspaces ADD COLUMN minimum_gain REAL;
ALTER TABLE workspaces ADD COLUMN maximum_gain REAL;

ALTER TABLE devices ADD COLUMN master_volume REAL NOT NULL DEFAULT 1.0;
ALTER TABLE devices ADD COLUMN queue_items INTEGER;
ALTER TABLE devices ADD COLUMN mix_streams INTEGER;

CREATE TABLE soundboards (
    id         INTEGER PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    slug       TEXT NOT NULL,
    name       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (user_id, slug),
    UNIQUE (id, user_id)
);

-- An item's ID is unique among all of its user's boards, so an agent names
-- just the item.
CREATE TABLE soundboard_items (
    id          INTEGER PRIMARY KEY,
    board_id    INTEGER NOT NULL,
    user_id     INTEGER NOT NULL,
    slug        TEXT NOT NULL,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('phrase', 'sound')),
    text        TEXT,
    file        TEXT,
    duration_ms INTEGER,
    bytes       INTEGER,
    created_at  INTEGER NOT NULL,
    UNIQUE (user_id, slug),
    FOREIGN KEY (board_id, user_id) REFERENCES soundboards(id, user_id) ON DELETE CASCADE,
    CHECK ((kind = 'phrase' AND text IS NOT NULL AND file IS NULL)
        OR (kind = 'sound' AND file IS NOT NULL AND text IS NULL))
);

CREATE TABLE workspace_soundboards (
    workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    board_id     INTEGER NOT NULL REFERENCES soundboards(id) ON DELETE CASCADE,
    PRIMARY KEY (workspace_id, board_id)
);
"#,
    // 8: one-time imports done (the profile's audio cues).
    r#"
CREATE TABLE imports (name TEXT PRIMARY KEY, at INTEGER NOT NULL);
"#,
    // 9: when an agent without a key last called, so the setup guide
    // knows one has connected.
    r#"
ALTER TABLE workspaces ADD COLUMN guest_last_used_at INTEGER;
"#,
    // 10: where a workspace's agents play when a call names no device or
    // tag: a JSON list of `{"device": …}` and `{"tag": …}`, in order.
    r#"
ALTER TABLE workspaces ADD COLUMN default_order TEXT NOT NULL DEFAULT '[]';
"#,
    // 11: a workspace plays the boards assigned to it, and no others:
    // a workspace that had soundboards switched off keeps none.
    r#"
DELETE FROM workspace_soundboards
 WHERE workspace_id IN (SELECT id FROM workspaces WHERE allow_boards = 0);
ALTER TABLE workspaces DROP COLUMN allow_boards;
"#,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UserId(i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceId(i64);

impl WorkspaceId {
    /// The raw row ID, for namespacing in-memory state per workspace.
    pub fn get(self) -> i64 {
        self.0
    }
}

/// The hardware ID that stands for the operating system's default output.
pub const SYSTEM_DEFAULT_HARDWARE_ID: &str = "system-default";

/// Saved settings for one server output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerOutputSettings {
    /// A platform output ID, or [`SYSTEM_DEFAULT_HARDWARE_ID`].
    pub hardware_id: String,
    pub name: String,
    /// `None` shows the OS's name for it.
    pub label: Option<String>,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub hidden: bool,
}

/// A browser device, once its listen-only credential has been checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub device: i64,
    pub user: UserId,
}

/// An agent token, once checked: who it belongs to. Which workspace a call
/// acts in is resolved per call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentIdentity {
    pub user: UserId,
    pub token_id: i64,
}

/// Who an MCP request comes from: an agent token, or nothing at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Principal {
    Agent(AgentIdentity),
    /// No token: allowed only in workspaces with guest access on.
    Guest,
}

/// Why a call has no workspace. An unknown workspace
/// and one the caller isn't assigned to are the same answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WorkspaceRefusal {
    #[error("this address is for another workspace")]
    Pinned,
    #[error("there is no such workspace")]
    Unknown,
    #[error("this agent isn't in any workspace")]
    NoWorkspace,
    #[error("this agent isn't in the default workspace; name one with `workspace`")]
    Required,
}

impl WorkspaceRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Pinned => "workspace_pinned",
            Self::Unknown => "unknown_workspace",
            Self::NoWorkspace => "no_workspace",
            Self::Required => "workspace_required",
        }
    }
}

/// A workspace as the UI and agents see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub id: WorkspaceId,
    /// The fixed ID agents use.
    pub slug: String,
    /// The display name.
    pub name: String,
    pub is_default: bool,
    pub guest_agents: bool,
    pub history: HistoryPolicy,
    /// `None`: the profile file's engine.
    pub voice: Option<WorkspaceVoice>,
}

/// A workspace's voice: an installed engine (`engines::MANIFEST` slug) and
/// one of its voices, which the engine module turns into engine options.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceVoice {
    pub engine: String,
    pub voice: String,
}

/// How long a workspace keeps its activity, and whether with the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryPolicy {
    /// Keep what was said; off keeps only who, when and where.
    pub keep_text: bool,
    /// How long items are kept while `keep_text` is on; off keeps them
    /// for [`HistoryPolicy::WITHOUT_TEXT_SECONDS`].
    pub retention_seconds: i64,
}

impl HistoryPolicy {
    pub const WITHOUT_TEXT_SECONDS: i64 = 86_400;

    /// How long an item is kept under this policy.
    pub fn kept_for(self) -> i64 {
        if self.keep_text {
            self.retention_seconds
        } else {
            Self::WITHOUT_TEXT_SECONDS
        }
    }
}

impl Default for HistoryPolicy {
    fn default() -> Self {
        Self {
            keep_text: false,
            retention_seconds: Self::WITHOUT_TEXT_SECONDS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub name: String,
    pub is_admin: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentToken {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub last_used_from: Option<String>,
    /// The slugs of its workspaces.
    pub workspaces: Vec<String>,
    /// The slug of its only workspace, when "Limit access to" was used.
    pub limited_to: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Browser,
    Server,
}

impl DeviceKind {
    fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Browser => "browser",
            DeviceKind::Server => "server",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: i64,
    pub kind: DeviceKind,
    /// The device ID agents use; restricted characters, stable.
    pub name: String,
    /// The display name, if one was given.
    pub label: Option<String>,
    pub hardware_id: Option<String>,
    pub enabled: bool,
    pub hidden: bool,
    pub tags: Vec<String>,
    pub last_seen_at: Option<i64>,
    pub created_at: i64,
}

/// A secret as handed to its holder exactly once. Never logged: `Debug` hides it.
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secret(<redacted>)")
    }
}

fn new_secret(prefix: &str) -> io::Result<Secret> {
    Ok(Secret(format!(
        "{prefix}{}",
        crate::private_file::random_token()?
    )))
}

fn hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// The database. Calls are blocking; async callers run them on a blocking
/// thread. One connection, guarded by a mutex: the load is a handful of
/// writes per minute.
pub struct Store {
    connection: Mutex<Connection>,
}

impl Store {
    /// Open the store in a checked data directory, creating the database and
    /// running any pending migrations.
    pub fn open(data_dir: &Path) -> Result<Self> {
        let data_dir = prepare_data_dir(data_dir)?;
        let path = data_dir.join(DATABASE_FILE);
        create_private_file(&path)?;
        let connection = Connection::open(&path)?;
        Self::with_connection(connection)
    }

    /// An in-memory store, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::with_connection(Connection::open_in_memory()?)
    }

    fn with_connection(mut connection: Connection) -> Result<Self> {
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock can't leave SQLite half-written:
        // every multi-statement change runs in a transaction.
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Create a user and its `default` workspace together.
    pub fn create_user(
        &self,
        name: &str,
        password_hash: Option<&str>,
        is_admin: bool,
    ) -> Result<User> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let at = now();
        let inserted = transaction.execute(
            "INSERT INTO users (name, password_hash, is_admin, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![name, password_hash, is_admin, at],
        );
        if let Err(error) = inserted {
            return Err(unique_violation(error, || format!("user `{name}`")));
        }
        let user = UserId(transaction.last_insert_rowid());
        // The first user's default workspace is `default`; a later user's
        // gets the next free slug, since slugs are unique on the server.
        let slug = free_slug(&transaction, DEFAULT_WORKSPACE)?;
        transaction.execute(
            "INSERT INTO workspaces (user_id, name, label, is_default, created_at)
             VALUES (?1, ?2, 'Default', 1, ?3)",
            params![user.0, slug, at],
        )?;
        append_audit(&transaction, Some(user), None, "cli", "user.create", name)?;
        transaction.commit()?;
        Ok(User {
            id: user,
            name: name.to_owned(),
            is_admin,
        })
    }

    /// The owner every server has: created on first use, with no password,
    /// a `default` workspace and guest agents on.
    pub fn ensure_owner(&self) -> Result<User> {
        if let Some(user) = self.users()?.into_iter().next() {
            return Ok(user);
        }
        let user = self.create_user(OWNER_NAME, None, true)?;
        let connection = self.lock();
        connection.execute(
            "UPDATE workspaces SET guest_agents = 1 WHERE user_id = ?1 AND is_default = 1",
            params![user.id.0],
        )?;
        Ok(user)
    }

    /// The user browsers are signed in as without asking: only while there's
    /// exactly one user and it has no password.
    pub fn automatic_sign_in(&self) -> Result<Option<User>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, name, is_admin, password_hash IS NULL FROM users ORDER BY id LIMIT 2",
        )?;
        let users: Vec<(User, bool)> = statement
            .query_map([], |row| {
                Ok((
                    User {
                        id: UserId(row.get(0)?),
                        name: row.get(1)?,
                        is_admin: row.get(2)?,
                    },
                    row.get(3)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(match users.as_slice() {
            [(user, true)] => Some(user.clone()),
            _ => None,
        })
    }

    /// Set or clear a user's password. Every session of that user ends, so
    /// browsers signed in without a password must sign in again.
    pub fn set_password(
        &self,
        user: UserId,
        password_hash: Option<&str>,
        actor: &str,
    ) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE users SET password_hash = ?1 WHERE id = ?2",
            params![password_hash, user.0],
        )?;
        transaction.execute("DELETE FROM sessions WHERE user_id = ?1", params![user.0])?;
        let action = if password_hash.is_some() {
            "password.set"
        } else {
            "password.clear"
        };
        append_audit(&transaction, Some(user), None, actor, action, "")?;
        transaction.commit()?;
        Ok(())
    }

    /// Every workspace's history policy, for the activity log.
    pub fn history_policies(&self) -> Result<Vec<(WorkspaceId, HistoryPolicy)>> {
        let connection = self.lock();
        let mut statement =
            connection.prepare("SELECT id, keep_text, retention_seconds FROM workspaces")?;
        let policies = statement
            .query_map([], |row| {
                Ok((
                    WorkspaceId(row.get(0)?),
                    HistoryPolicy {
                        keep_text: row.get(1)?,
                        retention_seconds: row.get(2)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(policies)
    }

    /// Give every workspace one history policy: the server-wide History
    /// setting of earlier versions, carried over once.
    pub fn adopt_history_policy(&self, history: HistoryPolicy) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE workspaces SET keep_text = ?1, retention_seconds = ?2",
            params![history.keep_text, history.retention_seconds.max(60)],
        )?;
        append_audit(
            &transaction,
            None,
            None,
            "server",
            "workspace.history",
            "carried over",
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The voice a workspace speaks with; `None`: the profile file's.
    pub fn workspace_voice(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceVoice>> {
        let found = self
            .lock()
            .query_row(
                "SELECT voice_engine, voice_id FROM workspaces WHERE id = ?1",
                params![workspace.0],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?;
        Ok(match found {
            Some((Some(engine), Some(voice))) => Some(WorkspaceVoice { engine, voice }),
            _ => None,
        })
    }

    /// The workspaces (display names) speaking with `engine`: chosen, or
    /// through OS default when that is `engine` (`os_default`). With
    /// `voice`, only those on that voice.
    pub fn workspaces_using(
        &self,
        engine: &str,
        voice: Option<&str>,
        os_default: bool,
    ) -> Result<Vec<String>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT COALESCE(label, name) FROM workspaces
             WHERE (voice_engine = ?1 AND (?2 IS NULL OR voice_id = ?2))
                OR (?3 AND ?2 IS NULL AND voice_engine IS NULL)
             ORDER BY COALESCE(label, name) COLLATE NOCASE",
        )?;
        let names = statement
            .query_map(params![engine, voice, os_default], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// The installed engines some workspace speaks with.
    /// Every workspace ID in use plus the reserved ones: New workspace
    /// shows the ID a name will get, as [`free_slug`] picks it.
    pub fn unavailable_slugs(&self) -> Result<Vec<String>> {
        let connection = self.lock();
        let mut statement = connection.prepare("SELECT name FROM workspaces")?;
        let mut slugs: Vec<String> = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        slugs.extend(RESERVED_SLUGS.iter().map(|slug| (*slug).to_owned()));
        Ok(slugs)
    }

    pub fn engines_in_use(&self) -> Result<Vec<String>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT DISTINCT voice_engine FROM workspaces WHERE voice_engine IS NOT NULL",
        )?;
        let engines = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(engines)
    }

    /// Whether a request without a token may go on: some workspace takes
    /// guests, or, for a workspace address, that workspace does.
    pub fn accepts_guests(&self, pinned: Option<&str>) -> Result<bool> {
        let connection = self.lock();
        Ok(match pinned {
            Some(slug) => connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM workspaces WHERE name = ?1 AND guest_agents = 1)",
                params![slug],
                |row| row.get(0),
            )?,
            None => connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM workspaces WHERE guest_agents = 1)",
                [],
                |row| row.get(0),
            )?,
        })
    }

    /// Like [`Self::accepts_guests`], and when the agent may go on, note
    /// that one without a key has called (at most once a minute).
    pub fn admit_guest(&self, pinned: Option<&str>) -> Result<bool> {
        if !self.accepts_guests(pinned)? {
            return Ok(false);
        }
        let at = now();
        self.lock().execute(
            "UPDATE workspaces SET guest_last_used_at = ?1
             WHERE guest_agents = 1 AND (?2 IS NULL OR name = ?2)
               AND (guest_last_used_at IS NULL OR guest_last_used_at <= ?1 - 60)",
            params![at, pinned],
        )?;
        Ok(true)
    }

    /// Whether an agent without a key has ever called.
    pub fn guest_has_called(&self) -> Result<bool> {
        Ok(self.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE guest_last_used_at IS NOT NULL)",
            [],
            |row| row.get(0),
        )?)
    }

    /// The workspace a call acts in: the address's, else
    /// the `workspace` argument's, else the default. A guest is the owner's;
    /// it reaches only workspaces with guest access on.
    pub fn resolve_workspace(
        &self,
        principal: Principal,
        pinned: Option<&str>,
        argument: Option<&str>,
    ) -> Result<std::result::Result<(UserId, WorkspaceId), WorkspaceRefusal>> {
        if let (Some(pinned), Some(argument)) = (pinned, argument)
            && pinned != argument
        {
            return Ok(Err(WorkspaceRefusal::Pinned));
        }
        let wanted = pinned.or(argument);
        let user = match principal {
            Principal::Agent(agent) => agent.user,
            Principal::Guest => self.ensure_owner()?.id,
        };
        let usable = self.usable_workspaces(principal)?;
        let found = match wanted {
            Some(slug) => usable.iter().find(|workspace| workspace.slug == slug),
            None => usable.iter().find(|workspace| workspace.is_default),
        };
        Ok(match found {
            Some(workspace) => Ok((user, workspace.id)),
            None if wanted.is_some() => Err(WorkspaceRefusal::Unknown),
            None if usable.is_empty() && matches!(principal, Principal::Agent(_)) => {
                Err(WorkspaceRefusal::NoWorkspace)
            }
            None if usable.is_empty() => Err(WorkspaceRefusal::Unknown),
            None => Err(WorkspaceRefusal::Required),
        })
    }

    /// The workspaces a caller may act in: an agent's assigned ones, or
    /// those that take guests.
    pub fn usable_workspaces(&self, principal: Principal) -> Result<Vec<Workspace>> {
        match principal {
            Principal::Agent(agent) => {
                let user = self.user(agent.user);
                Ok(user
                    .workspaces()?
                    .into_iter()
                    .filter(|workspace| {
                        user.agent_in(agent.token_id, workspace.id).unwrap_or(false)
                    })
                    .collect())
            }
            Principal::Guest => {
                let owner = self.ensure_owner()?.id;
                Ok(self
                    .user(owner)
                    .workspaces()?
                    .into_iter()
                    .filter(|workspace| workspace.guest_agents)
                    .collect())
            }
        }
    }

    pub fn user_by_name(&self, name: &str) -> Result<Option<User>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT id, name, is_admin FROM users WHERE name = ?1",
                params![name],
                |row| {
                    Ok(User {
                        id: UserId(row.get(0)?),
                        name: row.get(1)?,
                        is_admin: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Users, each with whether a password is set.
    pub fn users_with_password_state(&self) -> Result<Vec<(User, bool)>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, name, is_admin, password_hash IS NOT NULL FROM users ORDER BY id",
        )?;
        let users = statement
            .query_map([], |row| {
                Ok((
                    User {
                        id: UserId(row.get(0)?),
                        name: row.get(1)?,
                        is_admin: row.get(2)?,
                    },
                    row.get(3)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(users)
    }

    /// The user, while there is exactly one: signing in
    /// then asks only for the password.
    pub fn only_user(&self) -> Result<Option<User>> {
        let mut users = self.users()?;
        Ok(if users.len() == 1 { users.pop() } else { None })
    }

    pub fn users(&self) -> Result<Vec<User>> {
        let connection = self.lock();
        let mut statement =
            connection.prepare("SELECT id, name, is_admin FROM users ORDER BY id")?;
        let users = statement
            .query_map([], |row| {
                Ok(User {
                    id: UserId(row.get(0)?),
                    name: row.get(1)?,
                    is_admin: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(users)
    }

    /// The only way into a user's rows.
    pub fn user(&self, user: UserId) -> UserScope<'_> {
        UserScope { store: self, user }
    }

    /// Check an agent's bearer token. Revoked and unknown tokens are the same
    /// `None`; the caller answers both with one 401.
    pub fn authenticate_agent(
        &self,
        secret: &str,
        from: Option<&str>,
    ) -> Result<Option<AgentIdentity>> {
        if !secret.starts_with(AGENT_TOKEN_PREFIX) {
            return Ok(None);
        }
        let connection = self.lock();
        let identity = connection
            .query_row(
                "SELECT id, user_id FROM agent_tokens
                 WHERE secret_hash = ?1 AND revoked_at IS NULL",
                params![hash(secret)],
                |row| {
                    Ok(AgentIdentity {
                        token_id: row.get(0)?,
                        user: UserId(row.get(1)?),
                    })
                },
            )
            .optional()?;
        if let Some(identity) = identity {
            // Every MCP request authenticates; record use at most once a
            // minute per token unless the source address changes.
            let at = now();
            connection.execute(
                "UPDATE agent_tokens SET last_used_at = ?1, last_used_from = ?2
                 WHERE id = ?3 AND (last_used_at IS NULL OR last_used_at <= ?1 - 60
                                    OR last_used_from IS NOT ?2)",
                params![at, from, identity.token_id],
            )?;
        }
        Ok(identity)
    }

    /// A user and their password hash, for sign-in.
    pub fn user_with_password(&self, name: &str) -> Result<Option<(User, Option<String>)>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT id, name, is_admin, password_hash FROM users WHERE name = ?1",
                params![name],
                |row| {
                    Ok((
                        User {
                            id: UserId(row.get(0)?),
                            name: row.get(1)?,
                            is_admin: row.get(2)?,
                        },
                        row.get(3)?,
                    ))
                },
            )
            .optional()?)
    }

    /// Start a sign-in session that lasts `idle` seconds and renews itself
    /// while used. The secret goes in a cookie; only its hash is kept.
    pub fn create_session(&self, user: UserId, idle: i64) -> Result<Secret> {
        self.create_session_on(user, idle, None)
    }

    /// As [`Self::create_session`], noting which browser it is.
    pub fn create_session_on(
        &self,
        user: UserId,
        idle: i64,
        browser: Option<&str>,
    ) -> Result<Secret> {
        let secret = new_secret(SESSION_PREFIX)?;
        let at = now();
        let connection = self.lock();
        // Expired sessions are cleared whenever a new one starts.
        connection.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![at])?;
        connection.execute(
            "INSERT INTO sessions (id_hash, user_id, created_at, last_seen_at, expires_at, browser)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5)",
            params![hash(secret.expose()), user.0, at, at + idle, browser],
        )?;
        append_audit(&connection, Some(user), None, "user", "session.start", "")?;
        Ok(secret)
    }

    /// The session behind a cookie, if it was used within `idle` seconds.
    /// Each use (recorded at most once a minute) pushes the end `idle`
    /// seconds further, so a browser in use stays signed in.
    pub fn session(&self, secret: &str, idle: i64) -> Result<Option<Session>> {
        if !secret.starts_with(SESSION_PREFIX) {
            return Ok(None);
        }
        let at = now();
        let connection = self.lock();
        let found = connection
            .query_row(
                "SELECT u.id, u.name, u.is_admin, s.created_at, s.last_seen_at, s.expires_at
                 FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.id_hash = ?1",
                params![hash(secret)],
                |row| {
                    Ok((
                        Session {
                            user: User {
                                id: UserId(row.get(0)?),
                                name: row.get(1)?,
                                is_admin: row.get(2)?,
                            },
                            created_at: row.get(3)?,
                        },
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((session, last_seen, expires)) = found else {
            return Ok(None);
        };
        if expires <= at || last_seen + idle <= at {
            connection.execute(
                "DELETE FROM sessions WHERE id_hash = ?1",
                params![hash(secret)],
            )?;
            return Ok(None);
        }
        if last_seen + 60 <= at {
            connection.execute(
                "UPDATE sessions SET last_seen_at = ?1, expires_at = ?1 + ?2 WHERE id_hash = ?3",
                params![at, idle, hash(secret)],
            )?;
        }
        Ok(Some(session))
    }

    /// Use a setup code: the user it belongs to, if it's unused and
    /// unexpired. A code works once, even when two browsers race.
    pub fn redeem_setup_code(&self, typed: &str) -> Result<Option<UserId>> {
        let code = normalize_setup_code(typed);
        if code.len() != 10 {
            return Ok(None);
        }
        let at = now();
        let connection = self.lock();
        Ok(connection
            .query_row(
                "UPDATE setup_codes SET used_at = ?2
                 WHERE code_hash = ?1 AND used_at IS NULL AND expires_at > ?2
                 RETURNING user_id",
                params![hash(&code), at],
                |row| row.get(0).map(UserId),
            )
            .optional()?)
    }

    /// The browser device behind a listen-only credential, if it's still
    /// registered and enabled. Use is recorded at most once a minute.
    pub fn authenticate_device(&self, secret: &str) -> Result<Option<DeviceIdentity>> {
        if !secret.starts_with(DEVICE_CREDENTIAL_PREFIX) {
            return Ok(None);
        }
        let connection = self.lock();
        let found = connection
            .query_row(
                // Switched off is still this device: agents can't reach it,
                // but it can see itself and be switched on again. Removing
                // the device is what ends its credential.
                "SELECT id, user_id, last_seen_at FROM devices
                 WHERE credential_hash = ?1 AND kind = 'browser'",
                params![hash(secret)],
                |row| {
                    Ok((
                        DeviceIdentity {
                            device: row.get(0)?,
                            user: UserId(row.get(1)?),
                        },
                        row.get::<_, Option<i64>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((identity, last_seen)) = found else {
            return Ok(None);
        };
        let at = now();
        if last_seen.is_none_or(|seen| seen + 60 <= at) {
            connection.execute(
                "UPDATE devices SET last_seen_at = ?1 WHERE id = ?2",
                params![at, identity.device],
            )?;
        }
        Ok(Some(identity))
    }

    /// Sign out: the cookie stops working at once.
    pub fn end_session(&self, secret: &str) -> Result<()> {
        let connection = self.lock();
        let user: Option<i64> = connection
            .query_row(
                "DELETE FROM sessions WHERE id_hash = ?1 RETURNING user_id",
                params![hash(secret)],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(user) = user {
            append_audit(
                &connection,
                Some(UserId(user)),
                None,
                "user",
                "session.end",
                "",
            )?;
        }
        Ok(())
    }

    /// A user's live sign-ins, most recently used first; `current` marks
    /// the one behind `secret`.
    pub fn sessions_of(&self, user: UserId, secret: &str) -> Result<Vec<SignIn>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT rowid, browser, last_seen_at, id_hash = ?2 FROM sessions
             WHERE user_id = ?1 AND expires_at > ?3
             ORDER BY id_hash = ?2 DESC, last_seen_at DESC",
        )?;
        let rows = statement
            .query_map(params![user.0, hash(secret), now()], |row| {
                Ok(SignIn {
                    id: row.get(0)?,
                    browser: row.get(1)?,
                    last_seen_at: row.get(2)?,
                    current: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Sign one of the user's other browsers out (Settings › Account).
    pub fn end_sign_in(&self, user: UserId, id: i64, actor: &str) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let browser: Option<Option<String>> = transaction
            .query_row(
                "DELETE FROM sessions WHERE rowid = ?1 AND user_id = ?2 RETURNING browser",
                params![id, user.0],
                |row| row.get(0),
            )
            .optional()?;
        let Some(browser) = browser else {
            return Err(StoreError::NotFound("sign-in".into()));
        };
        append_audit(
            &transaction,
            Some(user),
            None,
            actor,
            "session.revoke",
            browser.as_deref().unwrap_or("a browser"),
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Add an audit entry that isn't part of another change.
    pub fn record(
        &self,
        user: Option<UserId>,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<()> {
        append_audit(&self.lock(), user, None, actor, action, detail)?;
        Ok(())
    }

    /// Audit entries, newest first.
    pub fn audit_entries(&self, limit: usize) -> Result<Vec<AuditEntry>> {
        let connection = self.lock();
        let mut statement = connection
            .prepare("SELECT at, actor, action, detail FROM audit_log ORDER BY id DESC LIMIT ?1")?;
        let entries = statement
            .query_map(params![limit as i64], |row| {
                Ok(AuditEntry {
                    at: row.get(0)?,
                    actor: row.get(1)?,
                    action: row.get(2)?,
                    detail: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(entries)
    }
}

/// A live sign-in session.
/// A signed-in browser, as Settings › Account lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignIn {
    /// Row ID: names it in a sign-out form without exposing the secret.
    pub id: i64,
    pub browser: Option<String>,
    pub last_seen_at: i64,
    /// The browser asking.
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub user: User,
    /// When the password was entered; "fresh" checks use this.
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub detail: String,
}

fn append_audit(
    connection: &Connection,
    user: Option<UserId>,
    workspace: Option<WorkspaceId>,
    actor: &str,
    action: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO audit_log (at, user_id, workspace_id, actor, action, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            now(),
            user.map(|user| user.0),
            workspace.map(|workspace| workspace.0),
            actor,
            action,
            detail
        ],
    )?;
    Ok(())
}

fn assign_to_default(connection: &Connection, user: UserId, device: i64) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT OR IGNORE INTO device_workspaces (device_id, workspace_id)
         SELECT ?1, id FROM workspaces WHERE user_id = ?2 AND is_default = 1",
        params![device, user.0],
    )?;
    Ok(())
}

fn workspace_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        id: WorkspaceId(row.get(0)?),
        slug: row.get(1)?,
        name: row.get(2)?,
        is_default: row.get(3)?,
        guest_agents: row.get(4)?,
        history: HistoryPolicy {
            keep_text: row.get(5)?,
            retention_seconds: row.get(6)?,
        },
        voice: match (row.get::<_, Option<String>>(7)?, row.get(8)?) {
            (Some(engine), Some(voice)) => Some(WorkspaceVoice { engine, voice }),
            _ => None,
        },
    })
}

/// `wanted`, or `wanted-2`, `wanted-3`, …: the first slug not yet taken.
fn free_slug(connection: &Connection, wanted: &str) -> Result<String> {
    let taken = |slug: &str| -> rusqlite::Result<bool> {
        connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE name = ?1)",
            params![slug],
            |row| row.get(0),
        )
    };
    if !taken(wanted)? && valid_slug(wanted) {
        return Ok(wanted.to_owned());
    }
    let base: String = wanted.chars().take(28).collect();
    let base = base.trim_end_matches('-');
    for number in 2.. {
        let slug = format!("{base}-{number}");
        if !taken(&slug)? {
            return Ok(slug);
        }
    }
    unreachable!()
}

fn unique_violation(error: rusqlite::Error, what: impl FnOnce() -> String) -> StoreError {
    match &error {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            StoreError::AlreadyExists(what())
        }
        _ => error.into(),
    }
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let known = MIGRATIONS.len() as i64;
    let found: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found > known {
        return Err(StoreError::NewerSchema { found, known });
    }
    for (index, step) in MIGRATIONS.iter().enumerate().skip(found as usize) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(step)?;
        transaction.pragma_update(None, "user_version", index as i64 + 1)?;
        transaction.commit()?;
    }
    Ok(())
}

/// One user's rows: their workspaces and devices.
pub struct UserScope<'a> {
    store: &'a Store,
    user: UserId,
}

impl<'a> UserScope<'a> {
    pub fn id(&self) -> UserId {
        self.user
    }

    /// A workspace of this user, by name. Another user's workspace is
    /// "not found", never reachable.
    pub fn workspace(&self, name: &str) -> Result<WorkspaceScope<'a>> {
        let id = self
            .store
            .lock()
            .query_row(
                "SELECT id FROM workspaces WHERE user_id = ?1 AND name = ?2",
                params![self.user.0, name],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("workspace `{name}`")))?;
        Ok(WorkspaceScope {
            store: self.store,
            user: self.user,
            workspace: WorkspaceId(id),
        })
    }

    /// The workspace an authenticated agent belongs to, checked against this user.
    pub fn workspace_by_id(&self, workspace: WorkspaceId) -> Result<WorkspaceScope<'a>> {
        let exists: bool = self.store.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE id = ?1 AND user_id = ?2)",
            params![workspace.0, self.user.0],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::NotFound("workspace".into()));
        }
        Ok(WorkspaceScope {
            store: self.store,
            user: self.user,
            workspace,
        })
    }

    /// This user's default workspace.
    pub fn default_workspace(&self) -> Result<WorkspaceScope<'a>> {
        let id = self
            .store
            .lock()
            .query_row(
                "SELECT id FROM workspaces WHERE user_id = ?1 AND is_default = 1",
                params![self.user.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("default workspace".into()))?;
        Ok(WorkspaceScope {
            store: self.store,
            user: self.user,
            workspace: WorkspaceId(id),
        })
    }

    /// This user's workspaces, the default first, then by name.
    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        let connection = self.store.lock();
        let mut statement = connection.prepare(
            "SELECT id, name, COALESCE(label, name), is_default, guest_agents, keep_text,
                    retention_seconds, voice_engine, voice_id FROM workspaces
             WHERE user_id = ?1 ORDER BY is_default DESC, COALESCE(label, name) COLLATE NOCASE",
        )?;
        let workspaces = statement
            .query_map(params![self.user.0], workspace_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(workspaces)
    }

    /// The IDs of this user's devices that are in no workspace.
    pub fn devices_without_workspace(&self) -> Result<Vec<String>> {
        let connection = self.store.lock();
        let mut statement = connection.prepare(
            "SELECT d.name FROM devices d WHERE d.user_id = ?1
             AND NOT EXISTS (SELECT 1 FROM device_workspaces a WHERE a.device_id = d.id)
             ORDER BY d.name",
        )?;
        let names = statement
            .query_map(params![self.user.0], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// A free slug made from a display name, for the New workspace form.
    pub fn suggest_slug(&self, name: &str) -> Result<String> {
        free_slug(&self.store.lock(), &slug_from(name))
    }

    /// Create a workspace. The slug is fixed from now on.
    pub fn create_workspace(&self, name: &str, slug: &str, actor: &str) -> Result<Workspace> {
        let name = clean_label(name)?;
        if !valid_slug(slug) {
            return Err(StoreError::InvalidSlug(slug.to_owned()));
        }
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let inserted = transaction.execute(
            "INSERT INTO workspaces (user_id, name, label, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![self.user.0, slug, name, now()],
        );
        if let Err(error) = inserted {
            return Err(unique_violation(error, || format!("workspace `{slug}`")));
        }
        let id = WorkspaceId(transaction.last_insert_rowid());
        append_audit(
            &transaction,
            Some(self.user),
            Some(id),
            actor,
            "workspace.create",
            &format!("{name} ({slug})"),
        )?;
        transaction.commit()?;
        Ok(Workspace {
            id,
            slug: slug.to_owned(),
            name,
            is_default: false,
            guest_agents: false,
            history: HistoryPolicy::default(),
            voice: None,
        })
    }

    /// Whether an agent token of this user is assigned to a workspace.
    pub fn agent_in(&self, token_id: i64, workspace: WorkspaceId) -> Result<bool> {
        Ok(self.store.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM agent_workspaces a
                 JOIN agent_tokens t ON t.id = a.token_id
                 WHERE a.token_id = ?1 AND a.workspace_id = ?2 AND t.user_id = ?3
                   AND t.revoked_at IS NULL)",
            params![token_id, workspace.0, self.user.0],
            |row| row.get(0),
        )?)
    }

    /// Create an agent token; the secret is returned once and only its hash
    /// kept. It joins the default workspace, or only `limited_to`.
    pub fn create_token(
        &self,
        name: &str,
        limited_to: Option<&str>,
        actor: &str,
    ) -> Result<Secret> {
        let name = clean_label(name)?;
        let name = name.as_str();
        let secret = new_secret(AGENT_TOKEN_PREFIX)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let workspace: Option<i64> = match limited_to {
            Some(slug) => transaction
                .query_row(
                    "SELECT id FROM workspaces WHERE user_id = ?1 AND name = ?2",
                    params![self.user.0, slug],
                    |row| row.get(0),
                )
                .optional()?,
            None => transaction
                .query_row(
                    "SELECT id FROM workspaces WHERE user_id = ?1 AND is_default = 1",
                    params![self.user.0],
                    |row| row.get(0),
                )
                .optional()?,
        };
        let workspace = workspace.ok_or_else(|| {
            StoreError::NotFound(format!("workspace `{}`", limited_to.unwrap_or("default")))
        })?;
        let inserted = transaction.execute(
            "INSERT INTO agent_tokens (user_id, name, secret_hash, created_at, limited_to)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.user.0,
                name,
                hash(secret.expose()),
                now(),
                limited_to.map(|_| workspace)
            ],
        );
        if let Err(error) = inserted {
            return Err(unique_violation(error, || format!("agent `{name}`")));
        }
        let token = transaction.last_insert_rowid();
        transaction.execute(
            "INSERT INTO agent_workspaces (token_id, workspace_id) VALUES (?1, ?2)",
            params![token, workspace],
        )?;
        append_audit(
            &transaction,
            Some(self.user),
            Some(WorkspaceId(workspace)),
            actor,
            "token.create",
            name,
        )?;
        transaction.commit()?;
        Ok(secret)
    }

    /// Live tokens with their workspaces, never their secrets.
    pub fn tokens(&self) -> Result<Vec<AgentToken>> {
        let connection = self.store.lock();
        let mut statement = connection.prepare(
            "SELECT t.name, t.created_at, t.last_used_at, t.last_used_from, t.id,
                    COALESCE((SELECT group_concat(name, char(31)) FROM
                              (SELECT w.name FROM agent_workspaces a JOIN workspaces w
                                 ON w.id = a.workspace_id
                               WHERE a.token_id = t.id ORDER BY w.is_default DESC, w.name)), ''),
                    (SELECT name FROM workspaces WHERE id = t.limited_to)
             FROM agent_tokens t
             WHERE t.user_id = ?1 AND t.revoked_at IS NULL ORDER BY t.name",
        )?;
        let tokens = statement
            .query_map(params![self.user.0], |row| {
                let workspaces: String = row.get(5)?;
                Ok(AgentToken {
                    id: row.get(4)?,
                    name: row.get(0)?,
                    created_at: row.get(1)?,
                    last_used_at: row.get(2)?,
                    last_used_from: row.get(3)?,
                    workspaces: if workspaces.is_empty() {
                        Vec::new()
                    } else {
                        workspaces.split('\u{1f}').map(str::to_owned).collect()
                    },
                    limited_to: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(tokens)
    }

    /// Rename an agent. Its key, workspaces and history stay; the agent
    /// itself never sees the name.
    pub fn rename_token(&self, name: &str, new_name: &str, actor: &str) -> Result<()> {
        // A display name only: the agent never sees it.
        let new_name = clean_label(new_name)?;
        let new_name = new_name.as_str();
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let renamed = transaction.execute(
            "UPDATE agent_tokens SET name = ?3
             WHERE user_id = ?1 AND name = ?2 AND revoked_at IS NULL",
            params![self.user.0, name, new_name],
        );
        match renamed {
            Ok(0) => return Err(StoreError::NotFound(format!("agent `{name}`"))),
            Ok(_) => {}
            Err(error) => return Err(unique_violation(error, || format!("agent `{new_name}`"))),
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "token.rename",
            &format!("{name} → {new_name}"),
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn revoke_token(&self, name: &str, actor: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let revoked = transaction.execute(
            "UPDATE agent_tokens SET revoked_at = ?1
             WHERE user_id = ?2 AND name = ?3 AND revoked_at IS NULL",
            params![now(), self.user.0, name],
        )?;
        if revoked == 0 {
            return Err(StoreError::NotFound(format!("agent `{name}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "token.revoke",
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// A single-use code that makes another browser one of this user's
    /// devices. Returned once, for display.
    pub fn create_setup_code(&self) -> Result<Secret> {
        let mut bytes = [0_u8; 10];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let code: String = bytes
            .iter()
            .map(|byte| char::from(SETUP_CODE_ALPHABET[usize::from(byte & 31)]))
            .collect();
        let at = now();
        let connection = self.store.lock();
        connection.execute(
            "DELETE FROM setup_codes WHERE expires_at <= ?1 OR used_at IS NOT NULL",
            params![at],
        )?;
        connection.execute(
            "INSERT INTO setup_codes (code_hash, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![hash(&code), self.user.0, at, at + SETUP_CODE_LIFETIME],
        )?;
        Ok(Secret(format!("{}-{}", &code[..5], &code[5..])))
    }

    /// Register a browser device; returns its listen-only credential, once.
    pub fn add_browser_device(&self, name: &str, tags: &[&str]) -> Result<(Device, Secret)> {
        self.add_named_browser_device(name, None, tags)
    }

    /// Register a browser device with a display name.
    pub fn add_named_browser_device(
        &self,
        name: &str,
        label: Option<&str>,
        tags: &[&str],
    ) -> Result<(Device, Secret)> {
        let label = label.map(clean_label).transpose()?;
        let credential = new_secret(DEVICE_CREDENTIAL_PREFIX)?;
        let device = self.insert_device(
            DeviceKind::Browser,
            name,
            Some(hash(credential.expose())),
            None,
            tags,
        )?;
        if label.is_some() {
            self.set_device_label(&device.name, label.as_deref())?;
            return Ok((self.device(&device.name)?, credential));
        }
        Ok((device, credential))
    }

    /// Set or clear a device's display name. Agents using its ID or other
    /// tags are unaffected.
    pub fn set_device_label(&self, name: &str, label: Option<&str>) -> Result<()> {
        let label = label.map(clean_label).transpose()?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE devices SET label = ?3 WHERE user_id = ?1 AND name = ?2",
            params![self.user.0, name, label],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("device `{name}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            "device.label",
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Switch a browser device on or off. Off, agents can't reach it; it
    /// keeps its credential, name and tags.
    pub fn set_device_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE devices SET enabled = ?3 WHERE user_id = ?1 AND name = ?2 AND kind = 'browser'",
            params![self.user.0, name, enabled],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("device `{name}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            if enabled { "device.on" } else { "device.off" },
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Record a server output, assigned to this user. New outputs start
    /// switched off.
    pub fn add_server_output(&self, name: &str, hardware_id: &str) -> Result<Device> {
        self.insert_device(DeviceKind::Server, name, None, Some(hardware_id), &[])
    }

    fn insert_device(
        &self,
        kind: DeviceKind,
        name: &str,
        credential_hash: Option<Vec<u8>>,
        hardware_id: Option<&str>,
        tags: &[&str],
    ) -> Result<Device> {
        check_name(name)?;
        for tag in tags {
            check_name(tag)?;
        }
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let enabled = kind == DeviceKind::Browser;
        let inserted = transaction.execute(
            "INSERT INTO devices (user_id, kind, name, credential_hash, hardware_id, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![self.user.0, kind.as_str(), name, credential_hash, hardware_id, enabled, now()],
        );
        if let Err(error) = inserted {
            return Err(unique_violation(error, || format!("device `{name}`")));
        }
        let id = transaction.last_insert_rowid();
        for tag in tags {
            transaction.execute(
                "INSERT OR IGNORE INTO device_tags (device_id, tag) VALUES (?1, ?2)",
                params![id, tag],
            )?;
        }
        assign_to_default(&transaction, self.user, id)?;
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            "device.add",
            name,
        )?;
        transaction.commit()?;
        drop(connection);
        self.device(name)
    }

    pub fn device(&self, name: &str) -> Result<Device> {
        self.devices()?
            .into_iter()
            .find(|device| device.name == name)
            .ok_or_else(|| StoreError::NotFound(format!("device `{name}`")))
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let connection = self.store.lock();
        let mut statement = connection.prepare(
            "SELECT d.id, d.kind, d.name, d.hardware_id, d.enabled, d.hidden, d.last_seen_at,
                    COALESCE((SELECT group_concat(tag, char(31)) FROM
                              (SELECT tag FROM device_tags t WHERE t.device_id = d.id ORDER BY tag)), ''),
                    d.label, d.created_at
             FROM devices d WHERE d.user_id = ?1 ORDER BY d.kind DESC, d.name",
        )?;
        let devices = statement
            .query_map(params![self.user.0], |row| {
                let kind: String = row.get(1)?;
                let tags: String = row.get(7)?;
                Ok(Device {
                    id: row.get(0)?,
                    kind: if kind == "server" {
                        DeviceKind::Server
                    } else {
                        DeviceKind::Browser
                    },
                    name: row.get(2)?,
                    label: row.get(8)?,
                    hardware_id: row.get(3)?,
                    enabled: row.get(4)?,
                    hidden: row.get(5)?,
                    last_seen_at: row.get(6)?,
                    created_at: row.get(9)?,
                    tags: if tags.is_empty() {
                        Vec::new()
                    } else {
                        tags.split('\u{1f}').map(str::to_owned).collect()
                    },
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(devices)
    }

    /// Save one server output's settings, by hardware ID:
    /// created the first time they're changed, kept while the hardware is
    /// unplugged. Hiding switches it off.
    pub fn save_server_output(&self, settings: &ServerOutputSettings) -> Result<()> {
        check_name(&settings.name)?;
        let label = settings.label.as_deref().map(clean_label).transpose()?;
        for tag in &settings.tags {
            check_name(tag)?;
        }
        let enabled = settings.enabled && !settings.hidden;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let existing: Option<i64> = transaction
            .query_row(
                "SELECT id FROM devices WHERE user_id = ?1 AND hardware_id = ?2",
                params![self.user.0, settings.hardware_id],
                |row| row.get(0),
            )
            .optional()?;
        let written = match existing {
            Some(id) => transaction
                .execute(
                    "UPDATE devices SET name = ?2, enabled = ?3, hidden = ?4, label = ?5 WHERE id = ?1",
                    params![id, settings.name, enabled, settings.hidden, label],
                )
                .map(|_| id),
            None => transaction
                .execute(
                    "INSERT INTO devices (user_id, kind, name, hardware_id, enabled, hidden, created_at, label)
                     VALUES (?1, 'server', ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        self.user.0,
                        settings.name,
                        settings.hardware_id,
                        enabled,
                        settings.hidden,
                        now(),
                        label
                    ],
                )
                .map(|_| transaction.last_insert_rowid()),
        };
        let id = written
            .map_err(|error| unique_violation(error, || format!("device `{}`", settings.name)))?;
        if existing.is_none() {
            // Until its first save an output counted as in the default
            // workspace; saving keeps it there.
            assign_to_default(&transaction, self.user, id)?;
        }
        transaction.execute("DELETE FROM device_tags WHERE device_id = ?1", params![id])?;
        for tag in &settings.tags {
            transaction.execute(
                "INSERT OR IGNORE INTO device_tags (device_id, tag) VALUES (?1, ?2)",
                params![id, tag],
            )?;
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            "output.save",
            &settings.name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Change a device's ID. Agents using the old ID stop reaching it.
    pub fn rename_device(&self, name: &str, new_name: &str) -> Result<()> {
        check_name(new_name)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let renamed = transaction.execute(
            "UPDATE devices SET name = ?3 WHERE user_id = ?1 AND name = ?2",
            params![self.user.0, name, new_name],
        );
        match renamed {
            Ok(0) => return Err(StoreError::NotFound(format!("device `{name}`"))),
            Ok(_) => {}
            Err(error) => return Err(unique_violation(error, || format!("device `{new_name}`"))),
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            "device.rename",
            &format!("{name} -> {new_name}"),
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Replace a device's tags.
    pub fn set_device_tags(&self, name: &str, tags: &[&str]) -> Result<()> {
        for tag in tags {
            check_name(tag)?;
        }
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let id: i64 = transaction
            .query_row(
                "SELECT id FROM devices WHERE user_id = ?1 AND name = ?2",
                params![self.user.0, name],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("device `{name}`")))?;
        transaction.execute("DELETE FROM device_tags WHERE device_id = ?1", params![id])?;
        for tag in tags {
            transaction.execute(
                "INSERT OR IGNORE INTO device_tags (device_id, tag) VALUES (?1, ?2)",
                params![id, tag],
            )?;
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            "device.tags",
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Remove a device; its credential stops working at once.
    pub fn remove_device(&self, name: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let removed = transaction.execute(
            "DELETE FROM devices WHERE user_id = ?1 AND name = ?2",
            params![self.user.0, name],
        )?;
        if removed == 0 {
            return Err(StoreError::NotFound(format!("device `{name}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            "user",
            "device.remove",
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }
}

/// One workspace: its settings and which agents and devices are in it.
pub struct WorkspaceScope<'a> {
    store: &'a Store,
    user: UserId,
    workspace: WorkspaceId,
}

impl WorkspaceScope<'_> {
    pub fn id(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn info(&self) -> Result<Workspace> {
        self.store
            .lock()
            .query_row(
                "SELECT id, name, COALESCE(label, name), is_default, guest_agents, keep_text,
                    retention_seconds, voice_engine, voice_id FROM workspaces
                 WHERE id = ?1 AND user_id = ?2",
                params![self.workspace.0, self.user.0],
                workspace_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("workspace".into()))
    }

    fn change(
        &self,
        sql: &str,
        value: &dyn rusqlite::ToSql,
        action: &str,
        detail: &str,
        actor: &str,
    ) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(sql, params![self.workspace.0, self.user.0, value])?;
        if changed == 0 {
            return Err(StoreError::NotFound("workspace".into()));
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            action,
            detail,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Change the display name; the slug stays.
    pub fn rename(&self, name: &str, actor: &str) -> Result<()> {
        let name = clean_label(name)?;
        self.change(
            "UPDATE workspaces SET label = ?3 WHERE id = ?1 AND user_id = ?2",
            &name,
            "workspace.rename",
            &name,
            actor,
        )
    }

    /// Make this the workspace calls use when they name none.
    pub fn make_default(&self, actor: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE workspaces SET is_default = 0 WHERE user_id = ?1",
            params![self.user.0],
        )?;
        let changed = transaction.execute(
            "UPDATE workspaces SET is_default = 1 WHERE id = ?1 AND user_id = ?2",
            params![self.workspace.0, self.user.0],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound("workspace".into()));
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            "workspace.default",
            "",
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Delete a workspace; its assignments go with it. The default can't
    /// be deleted.
    pub fn delete(&self, actor: &str) -> Result<()> {
        let info = self.info()?;
        if info.is_default {
            return Err(StoreError::Refused(
                "the default workspace can't be deleted".into(),
            ));
        }
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "DELETE FROM workspaces WHERE id = ?1 AND user_id = ?2",
            params![self.workspace.0, self.user.0],
        )?;
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "workspace.delete",
            &info.slug,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Whether agents without a token may use this workspace.
    pub fn guest_agents(&self) -> Result<bool> {
        Ok(self.info()?.guest_agents)
    }

    /// Turn guest access on or off for this workspace only.
    pub fn set_guest_agents(&self, on: bool, actor: &str) -> Result<()> {
        self.change(
            "UPDATE workspaces SET guest_agents = ?3 WHERE id = ?1 AND user_id = ?2",
            &on,
            if on { "guest.enable" } else { "guest.disable" },
            "",
            actor,
        )
    }

    /// Keep speech text, and for how long.
    pub fn set_history(&self, history: HistoryPolicy, actor: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE workspaces SET keep_text = ?3, retention_seconds = ?4
             WHERE id = ?1 AND user_id = ?2",
            params![
                self.workspace.0,
                self.user.0,
                history.keep_text,
                history.retention_seconds.max(60)
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound("workspace".into()));
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            "workspace.history",
            &if history.keep_text {
                format!("text {}s", history.retention_seconds)
            } else {
                "no text".to_owned()
            },
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Speak with `voice`, or with the profile file's engine.
    pub fn set_voice(&self, voice: Option<&WorkspaceVoice>, actor: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE workspaces SET voice_engine = ?3, voice_id = ?4
             WHERE id = ?1 AND user_id = ?2",
            params![
                self.workspace.0,
                self.user.0,
                voice.map(|voice| &voice.engine),
                voice.map(|voice| &voice.voice)
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound("workspace".into()));
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            "workspace.voice",
            &voice.map_or_else(
                || "profile".to_owned(),
                |voice| format!("{} {}", voice.engine, voice.voice),
            ),
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The IDs of the devices in this workspace.
    pub fn device_names(&self) -> Result<Vec<String>> {
        let connection = self.store.lock();
        let mut statement = connection.prepare(
            "SELECT d.name FROM device_workspaces a JOIN devices d ON d.id = a.device_id
             JOIN workspaces w ON w.id = a.workspace_id
             WHERE a.workspace_id = ?1 AND w.user_id = ?2 ORDER BY d.name",
        )?;
        let names = statement
            .query_map(params![self.workspace.0, self.user.0], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// Put a device of this user in this workspace, or take it out.
    pub fn set_device(&self, name: &str, on: bool, actor: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let device: i64 = transaction
            .query_row(
                "SELECT d.id FROM devices d JOIN workspaces w ON w.user_id = d.user_id
                 WHERE d.user_id = ?1 AND d.name = ?2 AND w.id = ?3",
                params![self.user.0, name, self.workspace.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("device `{name}`")))?;
        if on {
            transaction.execute(
                "INSERT OR IGNORE INTO device_workspaces (device_id, workspace_id) VALUES (?1, ?2)",
                params![device, self.workspace.0],
            )?;
        } else {
            transaction.execute(
                "DELETE FROM device_workspaces WHERE device_id = ?1 AND workspace_id = ?2",
                params![device, self.workspace.0],
            )?;
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            if on {
                "workspace.device.add"
            } else {
                "workspace.device.remove"
            },
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The names of the live agents in this workspace.
    pub fn agent_names(&self) -> Result<Vec<String>> {
        let connection = self.store.lock();
        let mut statement = connection.prepare(
            "SELECT t.name FROM agent_workspaces a JOIN agent_tokens t ON t.id = a.token_id
             WHERE a.workspace_id = ?1 AND t.user_id = ?2 AND t.revoked_at IS NULL ORDER BY t.name",
        )?;
        let names = statement
            .query_map(params![self.workspace.0, self.user.0], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// Put an agent in this workspace, or take it out. An agent limited to
    /// one workspace stays where it is.
    pub fn set_agent(&self, name: &str, on: bool, actor: &str) -> Result<()> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let (token, limited): (i64, bool) = transaction
            .query_row(
                "SELECT id, limited_to IS NOT NULL FROM agent_tokens
                 WHERE user_id = ?1 AND name = ?2 AND revoked_at IS NULL",
                params![self.user.0, name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("agent `{name}`")))?;
        if limited {
            return Err(StoreError::Refused(format!(
                "`{name}` is limited to one workspace"
            )));
        }
        let owned: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE id = ?1 AND user_id = ?2)",
            params![self.workspace.0, self.user.0],
            |row| row.get(0),
        )?;
        if !owned {
            return Err(StoreError::NotFound("workspace".into()));
        }
        if on {
            transaction.execute(
                "INSERT OR IGNORE INTO agent_workspaces (token_id, workspace_id) VALUES (?1, ?2)",
                params![token, self.workspace.0],
            )?;
        } else {
            transaction.execute(
                "DELETE FROM agent_workspaces WHERE token_id = ?1 AND workspace_id = ?2",
                params![token, self.workspace.0],
            )?;
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            if on {
                "workspace.agent.add"
            } else {
                "workspace.agent.remove"
            },
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_two_users() -> (Store, User, User) {
        let store = Store::open_in_memory().unwrap();
        let alice = store.create_user("alice", None, true).unwrap();
        let bob = store.create_user("bob", None, false).unwrap();
        (store, alice, bob)
    }

    #[test]
    fn migrations_run_once_and_a_newer_schema_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("server");
        Store::open(&data).unwrap();
        // Reopening runs nothing new.
        Store::open(&data).unwrap();

        let connection = Connection::open(data.join(DATABASE_FILE)).unwrap();
        connection.pragma_update(None, "user_version", 99).unwrap();
        drop(connection);
        assert!(matches!(
            Store::open(&data),
            Err(StoreError::NewerSchema { found: 99, .. })
        ));
    }

    /// Soundboards are allowed by assigning them: a workspace that had
    /// soundboards switched off comes out of the upgrade with none, and
    /// one that had them on keeps its boards.
    #[test]
    fn an_upgrade_keeps_only_the_boards_a_workspace_could_play() {
        let mut connection = Connection::open_in_memory().unwrap();
        for (index, step) in MIGRATIONS.iter().enumerate().take(10) {
            connection.execute_batch(step).unwrap();
            connection
                .pragma_update(None, "user_version", index as i64 + 1)
                .unwrap();
        }
        connection
            .execute_batch(
                "INSERT INTO users (id, name, created_at) VALUES (1, 'alice', 0);
                 INSERT INTO workspaces (id, user_id, name, created_at, allow_boards)
                     VALUES (1, 1, 'on', 0, 1), (2, 1, 'off', 0, 0);
                 INSERT INTO soundboards (id, user_id, slug, name, created_at)
                     VALUES (1, 1, 'alerts', 'Alerts', 0);
                 INSERT INTO workspace_soundboards VALUES (1, 1), (2, 1);",
            )
            .unwrap();
        migrate(&mut connection).unwrap();
        let kept: Vec<i64> = connection
            .prepare("SELECT workspace_id FROM workspace_soundboards ORDER BY workspace_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kept, [1]);
    }

    #[test]
    fn every_user_gets_a_default_workspace() {
        let (store, alice, bob) = store_with_two_users();
        assert!(store.user(alice.id).workspace(DEFAULT_WORKSPACE).is_ok());
        // Slugs are unique on the server, so a second user's default
        // workspace gets the next free one.
        let bobs = store
            .user(bob.id)
            .default_workspace()
            .unwrap()
            .info()
            .unwrap();
        assert_eq!(
            (bobs.slug.as_str(), bobs.name.as_str()),
            ("default-2", "Default")
        );
        assert!(matches!(
            store.create_user("alice", None, false),
            Err(StoreError::AlreadyExists(_))
        ));
    }

    #[test]
    fn tokens_are_shown_once_stored_hashed_and_join_the_default_workspace() {
        let (store, alice, _) = store_with_two_users();
        let workspace = store.user(alice.id);
        let secret = workspace
            .create_token("laptop-claude", None, "cli")
            .unwrap();
        assert!(secret.expose().starts_with(AGENT_TOKEN_PREFIX));
        assert_eq!(secret.expose().len(), AGENT_TOKEN_PREFIX.len() + 64);
        assert!(!format!("{secret:?}").contains(secret.expose()));

        let stored: Vec<u8> = store
            .lock()
            .query_row("SELECT secret_hash FROM agent_tokens", [], |row| row.get(0))
            .unwrap();
        assert_eq!(stored, hash(secret.expose()));

        let identity = store
            .authenticate_agent(secret.expose(), Some("192.168.1.30"))
            .unwrap()
            .unwrap();
        assert_eq!(identity.user, alice.id);
        let listed = workspace.tokens().unwrap();
        assert_eq!(listed[0].last_used_from.as_deref(), Some("192.168.1.30"));
        assert_eq!(listed[0].workspaces, ["default"]);
        assert_eq!(listed[0].limited_to, None);

        assert!(
            store
                .authenticate_agent("ask_agent_wrong", None)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .authenticate_agent("no-prefix", None)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            workspace.create_token("laptop-claude", None, "cli"),
            Err(StoreError::AlreadyExists(_))
        ));
    }

    #[test]
    fn a_revoked_token_stops_working_and_its_name_can_be_reused() {
        let (store, alice, _) = store_with_two_users();
        let workspace = store.user(alice.id);
        let secret = workspace.create_token("ci", None, "cli").unwrap();
        assert!(
            store
                .authenticate_agent(secret.expose(), None)
                .unwrap()
                .is_some()
        );
        workspace.revoke_token("ci", "cli").unwrap();
        assert!(
            store
                .authenticate_agent(secret.expose(), None)
                .unwrap()
                .is_none()
        );
        assert!(workspace.tokens().unwrap().is_empty());
        workspace.create_token("ci", None, "cli").unwrap();
        assert!(matches!(
            workspace.revoke_token("missing", "cli"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn one_users_scope_never_reaches_another_users_rows() {
        let (store, alice, bob) = store_with_two_users();
        let alice_scope = store.user(alice.id);
        let bob_scope = store.user(bob.id);
        alice_scope
            .create_token("shared-name", None, "cli")
            .unwrap();
        alice_scope
            .add_browser_device("iphone", &["phones"])
            .unwrap();

        assert!(bob_scope.tokens().unwrap().is_empty());
        assert!(matches!(
            bob_scope.revoke_token("shared-name", "cli"),
            Err(StoreError::NotFound(_))
        ));
        assert!(bob_scope.devices().unwrap().is_empty());
        assert!(matches!(
            bob_scope.remove_device("iphone"),
            Err(StoreError::NotFound(_))
        ));
        // The same names are free in bob's own space.
        bob_scope.create_token("shared-name", None, "cli").unwrap();
        bob_scope.add_browser_device("iphone", &[]).unwrap();

        // A workspace ID from another user isn't reachable either, nor
        // can one user's device or agent join it.
        let alice_workspace = alice_scope.workspace(DEFAULT_WORKSPACE).unwrap().id();
        assert!(matches!(
            bob_scope.workspace_by_id(alice_workspace),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            bob_scope.workspace(DEFAULT_WORKSPACE),
            Err(StoreError::NotFound(_))
        ));
        let bob_default = bob_scope.default_workspace().unwrap();
        assert!(matches!(
            bob_default.set_device("iphone", true, "cli"),
            Ok(()) // bob's own iphone
        ));
        assert_eq!(bob_default.device_names().unwrap(), ["iphone"]);
        assert!(matches!(
            bob_default.set_agent("missing", true, "cli"),
            Err(StoreError::NotFound(_))
        ));
        assert_eq!(alice_scope.devices().unwrap().len(), 1);
    }

    #[test]
    fn devices_keep_kind_rules_tags_and_unique_names() {
        let (store, alice, _) = store_with_two_users();
        let scope = store.user(alice.id);
        let (phone, credential) = scope
            .add_browser_device("iphone", &["phones", "default"])
            .unwrap();
        assert!(credential.expose().starts_with(DEVICE_CREDENTIAL_PREFIX));
        assert!(phone.enabled);
        assert_eq!(phone.tags, ["default", "phones"]);

        let speakers = scope
            .add_server_output("desk-speakers", "alsa:usb-1234")
            .unwrap();
        assert_eq!(speakers.kind, DeviceKind::Server);
        assert!(!speakers.enabled, "new server outputs start switched off");
        assert!(matches!(
            scope.add_server_output("iphone", "alsa:other"),
            Err(StoreError::AlreadyExists(_))
        ));
        assert!(matches!(
            scope.add_server_output("other", "alsa:usb-1234"),
            Err(StoreError::AlreadyExists(_))
        ));

        scope.remove_device("iphone").unwrap();
        assert_eq!(scope.devices().unwrap().len(), 1);
        let tags: i64 = store
            .lock()
            .query_row("SELECT count(*) FROM device_tags", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tags, 0, "tags go with their device");
    }

    #[test]
    fn first_use_creates_a_passwordless_owner_who_is_signed_in_automatically() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.automatic_sign_in().unwrap().is_none(), "no user yet");
        let owner = store.ensure_owner().unwrap();
        assert_eq!(owner.name, OWNER_NAME);
        assert_eq!(store.ensure_owner().unwrap(), owner, "created once");
        assert_eq!(store.automatic_sign_in().unwrap(), Some(owner.clone()));

        // Guests may use the owner's default workspace.
        let default = store.user(owner.id).workspace(DEFAULT_WORKSPACE).unwrap();
        assert!(default.guest_agents().unwrap());
        assert!(store.accepts_guests(None).unwrap());
        assert_eq!(
            store
                .resolve_workspace(Principal::Guest, None, None)
                .unwrap(),
            Ok((owner.id, default.id()))
        );
        default.set_guest_agents(false, "cli").unwrap();
        assert!(!store.accepts_guests(None).unwrap());
        default.set_guest_agents(true, "cli").unwrap();

        // A password ends automatic sign-in and every open session.
        let session = store.create_session(owner.id, 600).unwrap();
        store
            .set_password(owner.id, Some("$argon2id$fake"), "cli")
            .unwrap();
        assert!(store.automatic_sign_in().unwrap().is_none());
        assert!(store.session(session.expose(), 600).unwrap().is_none());
        store.set_password(owner.id, None, "cli").unwrap();
        assert!(store.automatic_sign_in().unwrap().is_some());

        // A second user ends it too.
        store.create_user("bob", None, false).unwrap();
        assert!(store.automatic_sign_in().unwrap().is_none());
    }

    #[test]
    fn setup_codes_work_once_and_forgive_how_they_are_typed() {
        let (store, alice, _) = store_with_two_users();
        let code = store.user(alice.id).create_setup_code().unwrap();
        let shown = code.expose();
        assert_eq!(shown.len(), 11);
        assert_eq!(&shown[5..6], "-");
        let typed = format!(" {} ", shown.to_ascii_lowercase().replace('-', " "));
        assert_eq!(store.redeem_setup_code(&typed).unwrap(), Some(alice.id));
        assert_eq!(store.redeem_setup_code(shown).unwrap(), None, "used once");
        assert_eq!(store.redeem_setup_code("00000-00000").unwrap(), None);
        assert_eq!(store.redeem_setup_code("short").unwrap(), None);

        let expired = store.user(alice.id).create_setup_code().unwrap();
        store
            .lock()
            .execute("UPDATE setup_codes SET expires_at = 0", [])
            .unwrap();
        assert_eq!(store.redeem_setup_code(expired.expose()).unwrap(), None);
        assert_eq!(normalize_setup_code("o1-Il"), "0111");
    }

    #[test]
    fn server_output_settings_are_saved_by_hardware_id() {
        let (store, alice, _) = store_with_two_users();
        let user = store.user(alice.id);
        let mut hdmi = ServerOutputSettings {
            hardware_id: "pulseaudio:hdmi".into(),
            name: "tv".into(),
            label: None,
            tags: vec!["lounge".into()],
            enabled: true,
            hidden: false,
        };
        user.save_server_output(&hdmi).unwrap();
        hdmi.name = "television".into();
        hdmi.hidden = true;
        user.save_server_output(&hdmi).unwrap();
        let saved: Vec<_> = user
            .devices()
            .unwrap()
            .into_iter()
            .filter(|device| device.kind == DeviceKind::Server)
            .collect();
        assert_eq!(saved.len(), 1, "updated in place");
        assert_eq!(saved[0].name, "television");
        assert!(
            saved[0].hidden && !saved[0].enabled,
            "hiding switches it off"
        );
        assert_eq!(saved[0].tags, ["lounge"]);
        user.add_browser_device("phone", &[]).unwrap();
        hdmi.name = "phone".into();
        assert!(matches!(
            user.save_server_output(&hdmi),
            Err(StoreError::AlreadyExists(_))
        ));
    }

    #[test]
    fn devices_are_renamed_retagged_and_names_checked() {
        let (store, alice, _) = store_with_two_users();
        let user = store.user(alice.id);
        assert!(matches!(
            user.add_browser_device("my phone", &[]),
            Err(StoreError::InvalidName(_))
        ));
        assert!(matches!(
            user.add_browser_device("phone", &["bad tag"]),
            Err(StoreError::InvalidName(_))
        ));
        user.add_browser_device("phone", &["default"]).unwrap();
        user.add_browser_device("tablet", &[]).unwrap();
        assert!(matches!(
            user.rename_device("phone", "tablet"),
            Err(StoreError::AlreadyExists(_))
        ));
        user.rename_device("phone", "pixel").unwrap();
        user.set_device_tags("pixel", &["kitchen", "default"])
            .unwrap();
        assert_eq!(user.device("pixel").unwrap().tags, ["default", "kitchen"]);
        assert!(matches!(
            user.rename_device("phone", "x"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn device_credentials_identify_their_device_until_removed() {
        let (store, alice, _) = store_with_two_users();
        let (phone, credential) = store
            .user(alice.id)
            .add_browser_device("phone", &[])
            .unwrap();
        let identity = store
            .authenticate_device(credential.expose())
            .unwrap()
            .unwrap();
        assert_eq!(
            identity,
            DeviceIdentity {
                device: phone.id,
                user: alice.id
            }
        );
        assert!(
            store
                .authenticate_device("ask_device_wrong")
                .unwrap()
                .is_none()
        );
        assert!(store.authenticate_device("ask_agent_x").unwrap().is_none());
        store.user(alice.id).remove_device("phone").unwrap();
        assert!(
            store
                .authenticate_device(credential.expose())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sessions_renew_while_used() {
        let (store, alice, _) = store_with_two_users();
        let secret = store.create_session(alice.id, 600).unwrap();
        store.lock().execute("UPDATE sessions SET last_seen_at = last_seen_at - 500, expires_at = expires_at - 500", []).unwrap();
        assert!(store.session(secret.expose(), 600).unwrap().is_some());
        let left: i64 = store
            .lock()
            .query_row(
                "SELECT expires_at - last_seen_at FROM sessions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(left, 600, "use pushed the end out again");
    }

    #[test]
    fn sessions_expire_by_lifetime_and_idleness_and_end_on_sign_out() {
        let (store, alice, _) = store_with_two_users();
        let secret = store.create_session(alice.id, 3600).unwrap();
        assert!(secret.expose().starts_with(SESSION_PREFIX));
        assert_eq!(
            store.session(secret.expose(), 600).unwrap().unwrap().user,
            alice
        );
        assert!(store.session("ask_session_wrong", 600).unwrap().is_none());
        assert!(store.session("other", 600).unwrap().is_none());

        // Idle for longer than allowed.
        store
            .lock()
            .execute("UPDATE sessions SET last_seen_at = last_seen_at - 700", [])
            .unwrap();
        assert!(store.session(secret.expose(), 600).unwrap().is_none());
        let left: i64 = store
            .lock()
            .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0, "a dead session is deleted when seen");

        // Past its end, however recently used.
        let secret = store.create_session(alice.id, 3600).unwrap();
        store
            .lock()
            .execute("UPDATE sessions SET expires_at = expires_at - 3601", [])
            .unwrap();
        assert!(store.session(secret.expose(), 600).unwrap().is_none());

        let secret = store.create_session(alice.id, 3600).unwrap();
        store.end_session(secret.expose()).unwrap();
        assert!(store.session(secret.expose(), 600).unwrap().is_none());
        let actions: Vec<String> = store
            .audit_entries(3)
            .unwrap()
            .into_iter()
            .map(|entry| entry.action)
            .collect();
        assert_eq!(actions[0], "session.end");
    }

    #[test]
    fn the_audit_log_is_append_only_and_holds_no_secrets() {
        let (store, alice, _) = store_with_two_users();
        let workspace = store.user(alice.id);
        let secret = workspace.create_token("ci", None, "cli").unwrap();
        workspace.revoke_token("ci", "cli").unwrap();
        let entries = store.audit_entries(10).unwrap();
        let actions: Vec<&str> = entries.iter().map(|entry| entry.action.as_str()).collect();
        assert_eq!(actions[..2], ["token.revoke", "token.create"]);
        assert!(
            entries
                .iter()
                .all(|entry| !entry.detail.contains(secret.expose()))
        );

        let connection = store.lock();
        assert!(
            connection
                .execute("UPDATE audit_log SET detail = 'x'", [])
                .is_err()
        );
        assert!(connection.execute("DELETE FROM audit_log", []).is_err());
    }

    /// The address pins, else the argument, else the
    /// default; assignment is the boundary, and an unassigned workspace
    /// looks like one that doesn't exist.
    #[test]
    fn a_call_uses_the_address_then_the_argument_then_the_default_workspace() {
        let store = Store::open_in_memory().unwrap();
        let owner = store.ensure_owner().unwrap();
        let user = store.user(owner.id);
        let blog = user
            .create_workspace("Blog site", "blog-site", "cli")
            .unwrap();
        let default = user.default_workspace().unwrap().id();
        user.create_token("laptop", None, "cli").unwrap();
        let secret = user.create_token("ci", None, "cli").unwrap();
        let agent = match store.authenticate_agent(secret.expose(), None).unwrap() {
            Some(identity) => Principal::Agent(identity),
            None => panic!("token didn't authenticate"),
        };
        let resolve = |pinned, argument| store.resolve_workspace(agent, pinned, argument).unwrap();

        assert_eq!(resolve(None, None), Ok((owner.id, default)));
        // Not assigned to the blog yet: the same answer as a made-up one.
        assert_eq!(
            resolve(None, Some("blog-site")),
            Err(WorkspaceRefusal::Unknown)
        );
        assert_eq!(
            resolve(None, Some("no-such")),
            Err(WorkspaceRefusal::Unknown)
        );
        assert_eq!(
            resolve(Some("blog-site"), None),
            Err(WorkspaceRefusal::Unknown)
        );

        user.workspace("blog-site")
            .unwrap()
            .set_agent("ci", true, "cli")
            .unwrap();
        assert_eq!(resolve(None, Some("blog-site")), Ok((owner.id, blog.id)));
        assert_eq!(resolve(Some("blog-site"), None), Ok((owner.id, blog.id)));
        assert_eq!(
            resolve(Some("blog-site"), Some("blog-site")),
            Ok((owner.id, blog.id))
        );
        // The address wins and says so; the model can't override it.
        assert_eq!(
            resolve(Some("blog-site"), Some("default")),
            Err(WorkspaceRefusal::Pinned)
        );

        // Out of the default: the plain address needs a name.
        user.default_workspace()
            .unwrap()
            .set_agent("ci", false, "cli")
            .unwrap();
        assert_eq!(resolve(None, None), Err(WorkspaceRefusal::Required));
        user.workspace("blog-site")
            .unwrap()
            .set_agent("ci", false, "cli")
            .unwrap();
        assert_eq!(resolve(None, None), Err(WorkspaceRefusal::NoWorkspace));

        // Guests reach only workspaces with guest access on.
        assert_eq!(
            store
                .resolve_workspace(Principal::Guest, Some("blog-site"), None)
                .unwrap(),
            Err(WorkspaceRefusal::Unknown)
        );
        assert!(!store.accepts_guests(Some("blog-site")).unwrap());
        user.workspace("blog-site")
            .unwrap()
            .set_guest_agents(true, "cli")
            .unwrap();
        assert!(store.accepts_guests(Some("blog-site")).unwrap());
        assert_eq!(
            store
                .resolve_workspace(Principal::Guest, None, Some("blog-site"))
                .unwrap(),
            Ok((owner.id, blog.id))
        );
        assert_eq!(
            store
                .resolve_workspace(Principal::Guest, None, None)
                .unwrap(),
            Ok((owner.id, default)),
            "several workspaces may take guests at once"
        );
    }

    /// A workspace speaks with the profile file's engine
    /// until it picks an installed engine and voice, which it keeps.
    #[test]
    fn a_workspace_keeps_its_voice_and_starts_on_the_profile_engine() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("server");
        let store = Store::open(&data).unwrap();
        let owner = store.create_user("owner", None, true).unwrap();
        let workspace = store.user(owner.id).default_workspace().unwrap();
        assert_eq!(workspace.info().unwrap().voice, None);

        let voice = WorkspaceVoice {
            engine: "pocket-tts".into(),
            voice: "alba".into(),
        };
        workspace.set_voice(Some(&voice), "owner").unwrap();
        let id = workspace.id();
        drop(store);
        let store = Store::open(&data).unwrap();
        assert_eq!(store.workspace_voice(id).unwrap(), Some(voice));

        store
            .user(owner.id)
            .default_workspace()
            .unwrap()
            .set_voice(None, "owner")
            .unwrap();
        assert_eq!(store.workspace_voice(id).unwrap(), None);
    }

    /// An engine (or a Pocket TTS voice) can't be removed while a
    /// workspace speaks with it, chosen or through OS default.
    #[test]
    fn an_engine_is_used_by_workspaces_on_it_and_on_os_default_when_that_is_it() {
        let store = Store::open_in_memory().unwrap();
        let owner = store.ensure_owner().unwrap();
        let user = store.user(owner.id);
        user.create_workspace("Blog", "blog", "cli").unwrap();
        user.workspace("blog")
            .unwrap()
            .set_voice(
                Some(&WorkspaceVoice {
                    engine: "pocket-tts".into(),
                    voice: "alba".into(),
                }),
                "owner",
            )
            .unwrap();
        // The default workspace stays on OS default.
        assert_eq!(
            store.workspaces_using("pocket-tts", None, false).unwrap(),
            ["Blog"]
        );
        assert_eq!(
            store
                .workspaces_using("pocket-tts", Some("alba"), false)
                .unwrap(),
            ["Blog"]
        );
        assert!(
            store
                .workspaces_using("pocket-tts", Some("bill"), false)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .workspaces_using("espeak-ng", None, false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.workspaces_using("espeak-ng", None, true).unwrap(),
            ["Default"]
        );
    }

    /// An agent's name is only a label: renamed freely (unique, 1 to 64
    /// characters), its key keeps working.
    #[test]
    fn an_agent_is_renamed_and_keeps_its_key() {
        let store = Store::open_in_memory().unwrap();
        let owner = store.ensure_owner().unwrap();
        let user = store.user(owner.id);
        let secret = user.create_token("laptop", None, "owner").unwrap();
        user.create_token("desk", None, "owner").unwrap();
        assert!(matches!(
            user.rename_token("laptop", "desk", "owner"),
            Err(StoreError::AlreadyExists(_))
        ));
        // Only a display name: spaces and any letters are fine.
        assert!(matches!(
            user.rename_token("laptop", "", "owner"),
            Err(StoreError::InvalidLabel)
        ));
        user.rename_token("laptop", "Work laptop · Claude", "owner")
            .unwrap();
        assert!(
            store
                .authenticate_agent(secret.expose(), None)
                .unwrap()
                .is_some()
        );
        let names: Vec<String> = user
            .tokens()
            .unwrap()
            .into_iter()
            .map(|token| token.name)
            .collect();
        assert!(
            names.contains(&"Work laptop · Claude".to_owned()),
            "{names:?}"
        );
        assert!(!names.contains(&"laptop".to_owned()));
    }

    #[test]
    fn workspaces_have_fixed_slugs_and_hold_assigned_agents_and_devices() {
        let store = Store::open_in_memory().unwrap();
        let owner = store.ensure_owner().unwrap();
        let user = store.user(owner.id);
        assert_eq!(user.suggest_slug("Blog site").unwrap(), "blog-site");
        assert_eq!(user.suggest_slug("Default").unwrap(), "default-2");
        assert_eq!(user.suggest_slug("  42 API!! ").unwrap(), "api-2");
        for bad in ["Blog", "blog-", "a--b", "w", "api", "admin", "1blog", ""] {
            assert!(!valid_slug(bad), "{bad}");
            assert!(matches!(
                user.create_workspace("X", bad, "cli"),
                Err(StoreError::InvalidSlug(_))
            ));
        }
        let blog = user
            .create_workspace("Blog site", "blog-site", "cli")
            .unwrap();
        assert!(matches!(
            user.create_workspace("Other", "blog-site", "cli"),
            Err(StoreError::AlreadyExists(_))
        ));

        // New devices and agents join the default workspace.
        user.add_browser_device("iphone", &[]).unwrap();
        user.create_token("laptop", None, "cli").unwrap();
        let default = user.default_workspace().unwrap();
        assert_eq!(default.device_names().unwrap(), ["iphone"]);
        assert_eq!(default.agent_names().unwrap(), ["laptop"]);

        // "Limit access to": the only workspace, and it stays there.
        user.create_token("ci", Some("blog-site"), "cli").unwrap();
        let ci = user
            .tokens()
            .unwrap()
            .into_iter()
            .find(|t| t.name == "ci")
            .unwrap();
        assert_eq!(
            (ci.workspaces.as_slice(), ci.limited_to.as_deref()),
            (&["blog-site".to_owned()][..], Some("blog-site"))
        );
        assert!(matches!(
            default.set_agent("ci", true, "cli"),
            Err(StoreError::Refused(_))
        ));

        // Renaming keeps the slug; the default can't be deleted, others can.
        let blog_scope = user.workspace("blog-site").unwrap();
        blog_scope.rename("Blog", "cli").unwrap();
        assert_eq!(blog_scope.info().unwrap().slug, "blog-site");
        assert!(matches!(default.delete("cli"), Err(StoreError::Refused(_))));
        blog_scope.make_default("cli").unwrap();
        assert!(
            user.workspace("blog-site")
                .unwrap()
                .info()
                .unwrap()
                .is_default
        );
        assert!(
            !user
                .workspace(DEFAULT_WORKSPACE)
                .unwrap()
                .info()
                .unwrap()
                .is_default
        );
        user.workspace(DEFAULT_WORKSPACE)
            .unwrap()
            .delete("cli")
            .unwrap();
        assert_eq!(user.workspaces().unwrap().len(), 1);
        assert_eq!(user.workspaces().unwrap()[0].id, blog.id);
    }

    #[cfg(unix)]
    #[test]
    fn the_data_directory_is_created_private_and_loose_permissions_are_refused() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("nested/server");
        let open = Store::open(&data).unwrap();
        open.create_user("alice", None, true).unwrap();
        // While open, SQLite's -wal and -shm files exist too; a second
        // process (the CLI while the server runs) must find them private.
        let names: Vec<String> = fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|name| name.ends_with("-wal")), "{names:?}");
        assert!(
            Store::open(&data).is_ok(),
            "a second opener accepts the live WAL files"
        );
        drop(open);
        assert_eq!(
            fs::metadata(&data).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for entry in fs::read_dir(&data).unwrap() {
            let entry = entry.unwrap();
            assert_eq!(
                entry.metadata().unwrap().permissions().mode() & 0o077,
                0,
                "{:?} is not private",
                entry.file_name()
            );
        }

        fs::set_permissions(data.join(DATABASE_FILE), fs::Permissions::from_mode(0o644)).unwrap();
        let error = Store::open(&data).err().unwrap().to_string();
        assert!(error.contains("chmod 600"), "{error}");
        fs::set_permissions(data.join(DATABASE_FILE), fs::Permissions::from_mode(0o600)).unwrap();

        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        let error = Store::open(&data).err().unwrap().to_string();
        assert!(error.contains("chmod 700"), "{error}");
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();

        let link = directory.path().join("link");
        std::os::unix::fs::symlink(&data, &link).unwrap();
        assert!(
            Store::open(&link)
                .err()
                .unwrap()
                .to_string()
                .contains("symbolic link")
        );
        assert!(Store::open(Path::new("relative/dir")).is_err());
    }
}
