//! Server settings (design.md §9): kept in the database, one row per dotted
//! key (`server.longest_sound_seconds`), each a TOML value, so the web UI
//! and `agent-speak config get/set` share them. An earlier version's
//! `settings.toml` is imported once, then renamed.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::LogLevel,
    devices::DeviceGroups,
    store::{HistoryPolicy, Store},
};

/// The file earlier versions wrote; imported once.
pub const SETTINGS_FILE: &str = "settings.toml";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WebSettings {
    /// Earlier versions' server-wide History: read once, carried over to
    /// the workspaces (design.md §11.3), and not written again.
    #[serde(default, skip_serializing)]
    pub history: HistorySettings,
    #[serde(default)]
    pub devices: DeviceGroupSettings,
    /// Settings › Engines: the OpenAI-compatible endpoint and the Hugging
    /// Face token (design.md §9).
    #[serde(default)]
    pub engines: crate::engines::EngineSettings,
    /// Settings › Server.
    #[serde(default)]
    pub server: ServerSettings,
}

/// Devices › the group switches. Missing values are on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceGroupSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub this_computer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browsers: Option<bool>,
}

/// Settings › History of earlier versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistorySettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_text: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_seconds: Option<i64>,
}

/// Settings › Server (design.md §9): ceilings that protect the machine.
/// Missing values take the defaults below.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerSettings {
    /// Any sound or speech stops here; 0 is no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest_sound_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_megabytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<LogLevel>,
}

impl ServerSettings {
    pub const UPLOAD_SECONDS: u64 = 30;
    pub const UPLOAD_MEGABYTES: u64 = 5;

    pub fn upload_seconds(&self) -> u64 {
        self.upload_seconds.unwrap_or(Self::UPLOAD_SECONDS)
    }

    pub fn upload_bytes(&self) -> u64 {
        self.upload_megabytes.unwrap_or(Self::UPLOAD_MEGABYTES) * 1024 * 1024
    }

    pub fn check(&self) -> Result<(), String> {
        if matches!(self.longest_sound_seconds, Some(3601..)) {
            return Err("Longest sound is at most 3600 s.".into());
        }
        if matches!(self.upload_seconds, Some(0 | 601..)) {
            return Err("Longest upload is 1 to 600 s.".into());
        }
        if matches!(self.upload_megabytes, Some(0 | 101..)) {
            return Err("Largest upload is 1 to 100 MB.".into());
        }
        Ok(())
    }
}

static SERVER: RwLock<ServerSettings> = RwLock::new(ServerSettings {
    longest_sound_seconds: None,
    upload_seconds: None,
    upload_megabytes: None,
    log_level: None,
});

/// Settings › Server as in effect now.
pub fn server() -> ServerSettings {
    SERVER
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Applied when the log level changes; set by `main`.
type LogLevelHook = Box<dyn Fn(LogLevel) + Send + Sync>;
static LOG_LEVEL_HOOK: RwLock<Option<LogLevelHook>> = RwLock::new(None);

pub fn on_log_level(hook: impl Fn(LogLevel) + Send + Sync + 'static) {
    *LOG_LEVEL_HOOK
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Box::new(hook));
}

impl WebSettings {
    /// What the device groups are set to now.
    pub fn current(groups: &DeviceGroups) -> Self {
        Self {
            history: HistorySettings::default(),
            devices: DeviceGroupSettings {
                this_computer: Some(groups.this_computer()),
                browsers: Some(groups.browsers()),
            },
            engines: crate::engines::settings(),
            server: server(),
        }
    }

    /// Put these settings in effect.
    pub fn apply(&self, groups: &DeviceGroups) {
        groups.set(
            self.devices.this_computer.unwrap_or(true),
            self.devices.browsers.unwrap_or(true),
        );
        crate::engines::set_settings(self.engines.clone());
        let level_changed = server().log_level != self.server.log_level;
        *SERVER
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.server.clone();
        if level_changed
            && let Some(level) = self.server.log_level
            && let Some(hook) = LOG_LEVEL_HOOK
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
        {
            hook(level);
        }
    }

    /// The History setting an earlier version saved, if any.
    pub fn earlier_history(&self) -> Option<HistoryPolicy> {
        if self.history == HistorySettings::default() {
            return None;
        }
        let defaults = HistoryPolicy::default();
        Some(HistoryPolicy {
            keep_text: self.history.keep_text.unwrap_or(defaults.keep_text),
            retention_seconds: self
                .history
                .retention_seconds
                .unwrap_or(defaults.retention_seconds),
        })
    }

    /// The settings as dotted keys and TOML values.
    pub fn to_keys(&self) -> BTreeMap<String, String> {
        let mut keys = BTreeMap::new();
        if let Ok(toml::Value::Table(table)) = toml::Value::try_from(self) {
            flatten("", &table, &mut keys);
        }
        keys
    }

    /// Settings from dotted keys; an unknown key or a wrong value is an
    /// error naming it.
    pub fn from_keys(keys: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut root = toml::Table::new();
        for (key, value) in keys {
            let value = parse_value(value).map_err(|error| format!("{key}: {error}"))?;
            let mut table = &mut root;
            let mut parts = key.split('.').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    table.insert(part.to_owned(), value.clone());
                } else {
                    table = table
                        .entry(part.to_owned())
                        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                        .as_table_mut()
                        .ok_or_else(|| format!("{key}: not a section"))?;
                }
            }
        }
        let settings: Self = toml::Value::Table(root)
            .try_into()
            .map_err(|error: toml::de::Error| error.message().to_owned())?;
        settings.server.check()?;
        Ok(settings)
    }
}

/// One TOML value as written after `key = `.
pub fn parse_value(text: &str) -> Result<toml::Value, String> {
    let mut table: toml::Table =
        toml::from_str(&format!("value = {text}")).map_err(|error| error.message().to_owned())?;
    table.remove("value").ok_or_else(|| "no value".to_owned())
}

fn flatten(prefix: &str, table: &toml::Table, keys: &mut BTreeMap<String, String>) {
    for (key, value) in table {
        let key = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(inner) => flatten(&key, inner, keys),
            other => {
                keys.insert(key, other.to_string());
            }
        }
    }
}

/// Keys whose values are secrets: shown as `"<saved>"`, never printed.
pub fn is_secret(key: &str) -> bool {
    key.ends_with("api_key") || key.ends_with("token")
}

/// Put every device's saved playback in effect (design.md §9).
pub fn apply_device_playback(store: &Store) -> crate::store::Result<()> {
    let limits = store
        .device_playbacks()?
        .into_iter()
        .map(|(name, playback)| {
            (
                name,
                crate::playback::DeviceLimits {
                    master_volume: playback.master_volume as f32,
                    queue_items: playback.queue_items.map(|items| items as usize),
                    mix_streams: playback.mix_streams.map(|streams| streams as usize),
                },
            )
        })
        .collect();
    crate::playback::set_device_limits(limits);
    Ok(())
}

/// Watch the database for changes another process commits, and put them
/// in effect: server settings, device playback, and agents' tool lists.
pub async fn follow_store(
    store: Arc<Store>,
    settings: Arc<SettingsFile>,
    server: crate::mcp::AgentSpeakServer,
    stop: tokio_util::sync::CancellationToken,
) {
    let version = |store: Arc<Store>| async move {
        tokio::task::spawn_blocking(move || store.data_version().ok())
            .await
            .ok()
            .flatten()
    };
    let mut seen = version(store.clone()).await;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
        }
        let now = version(store.clone()).await;
        if now == seen {
            continue;
        }
        seen = now;
        let (store, settings) = (store.clone(), settings.clone());
        let loaded = tokio::task::spawn_blocking(move || {
            apply_device_playback(&store).map_err(|error| error.to_string())?;
            settings.load()
        })
        .await;
        match loaded {
            Ok(Ok(saved)) => saved.apply(server.devices().groups()),
            Ok(Err(error)) => tracing::warn!(%error, "changed settings weren't applied"),
            Err(_) => {}
        }
        server.notify_tools_changed().await;
        tracing::info!("applied changes made outside the server");
    }
}

/// The server settings in the database.
pub struct SettingsFile {
    store: Arc<Store>,
    legacy: PathBuf,
}

impl SettingsFile {
    pub fn new(store: Arc<Store>, data_dir: &Path) -> Self {
        Self {
            store,
            legacy: data_dir.join(SETTINGS_FILE),
        }
    }

    /// The saved settings; none saved yet is the defaults.
    pub fn load(&self) -> Result<WebSettings, String> {
        let keys = self.store.settings().map_err(|error| error.to_string())?;
        WebSettings::from_keys(&keys)
    }

    pub fn save(&self, settings: &WebSettings) -> io::Result<()> {
        self.save_as(settings, "user")
    }

    pub fn save_as(&self, settings: &WebSettings, actor: &str) -> io::Result<()> {
        settings.server.check().map_err(io::Error::other)?;
        self.store
            .replace_settings(&settings.to_keys(), actor)
            .map_err(io::Error::other)
    }

    /// An earlier version's `settings.toml`, moved into the database once
    /// and renamed `settings.toml.imported`. Returns what it held, so an
    /// earlier server-wide History can still be carried over.
    pub fn import_earlier_file(&self) -> Result<Option<WebSettings>, String> {
        let text = match fs::read_to_string(&self.legacy) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let settings: WebSettings = toml::from_str(&text)
            .map_err(|error| format!("{}: {}", self.legacy.display(), error.message()))?;
        if self
            .store
            .settings()
            .map_err(|error| error.to_string())?
            .is_empty()
        {
            self.save_as(&settings, "import")
                .map_err(|error| error.to_string())?;
        }
        fs::rename(&self.legacy, self.legacy.with_extension("toml.imported"))
            .map_err(|error| error.to_string())?;
        Ok(Some(settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> (tempfile::TempDir, SettingsFile) {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("server");
        let store = Arc::new(Store::open(&data).unwrap());
        let file = SettingsFile::new(store, &data);
        (directory, file)
    }

    /// One store (design.md §9): settings live in the database and come
    /// back after a restart; secrets included, but the activity log names
    /// only the keys.
    #[test]
    fn settings_survive_a_restart_in_the_database() {
        let (_directory, file) = opened();
        assert_eq!(file.load().unwrap(), WebSettings::default());
        let groups = DeviceGroups::default();
        groups.set(true, false);
        let mut settings = WebSettings::current(&groups);
        settings.server.longest_sound_seconds = Some(30);
        settings.engines.pocket = Some(crate::engines::PocketSettings {
            hf_token: "hf_secret".into(),
        });
        file.save(&settings).unwrap();
        let loaded = file.load().unwrap();
        assert_eq!(loaded.server.longest_sound_seconds, Some(30));
        assert_eq!(
            loaded
                .engines
                .pocket
                .as_ref()
                .map(|pocket| pocket.hf_token.as_str()),
            Some("hf_secret")
        );
        let restarted = DeviceGroups::default();
        loaded.apply(&restarted);
        assert!(restarted.this_computer() && !restarted.browsers());
        let log = file.store.audit_entries(5).unwrap();
        assert!(log.iter().all(|entry| !entry.detail.contains("hf_secret")));
        assert!(
            log.iter()
                .any(|entry| entry.detail.contains("engines.pocket-tts.hf_token"))
        );
    }

    /// An earlier version's file is imported once and renamed; its
    /// server-wide History is still handed back to be carried over.
    #[test]
    fn an_earlier_settings_file_is_imported_once() {
        let (directory, file) = opened();
        let data = directory.path().join("server");
        fs::write(
            data.join(SETTINGS_FILE),
            "[history]\nkeep_text = true\nretention_seconds = 604800\n\n[devices]\nbrowsers = false\n",
        )
        .unwrap();
        let imported = file.import_earlier_file().unwrap().unwrap();
        assert_eq!(
            imported.earlier_history(),
            Some(HistoryPolicy {
                keep_text: true,
                retention_seconds: 604_800
            })
        );
        assert_eq!(file.load().unwrap().devices.browsers, Some(false));
        assert!(!data.join(SETTINGS_FILE).exists());
        assert!(data.join("settings.toml.imported").exists());
        assert!(file.import_earlier_file().unwrap().is_none());
    }

    #[test]
    fn a_wrong_key_or_value_is_named() {
        let keys = BTreeMap::from([("server.longest_sound".to_owned(), "30".to_owned())]);
        assert!(
            WebSettings::from_keys(&keys)
                .unwrap_err()
                .contains("longest_sound")
        );
        let keys = BTreeMap::from([(
            "server.longest_sound_seconds".to_owned(),
            "\"thirty\"".to_owned(),
        )]);
        assert!(WebSettings::from_keys(&keys).is_err());
    }
}
