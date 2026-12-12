//! Settings changed in the web UI (design.md §9): a server-owned TOML file
//! in the data directory, separate from the user's hand-edited profile,
//! which is never rewritten. Read once at startup; rewritten whole, through
//! a private temporary file and a rename, after each change.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

use crate::{devices::DeviceGroups, store::HistoryPolicy};

pub const SETTINGS_FILE: &str = "settings.toml";

const HEADER: &str = "# Written by Agent Speak's web UI (Settings). Read at startup.\n\n";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WebSettings {
    /// Earlier versions' server-wide History: read once, carried over to
    /// the workspaces (design.md §11.3), and not written again.
    #[serde(default, skip_serializing)]
    pub history: HistorySettings,
    #[serde(default)]
    pub devices: DeviceGroupSettings,
    /// Settings › Engines: the OpenAI-compatible endpoint (design.md §9).
    /// The file is private, like the data directory, as it holds the key.
    #[serde(default)]
    pub engines: crate::engines::EngineSettings,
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
        }
    }

    pub fn apply(&self, groups: &DeviceGroups) {
        groups.set(
            self.devices.this_computer.unwrap_or(true),
            self.devices.browsers.unwrap_or(true),
        );
        crate::engines::set_settings(self.engines.clone());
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
}

pub struct SettingsFile {
    path: PathBuf,
    /// One write at a time.
    writing: Mutex<()>,
}

impl SettingsFile {
    /// In a data directory already checked by `store::prepare_data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(SETTINGS_FILE),
            writing: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The saved settings; none saved yet is the defaults.
    pub fn load(&self) -> Result<WebSettings, String> {
        match fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str(&text).map_err(|error| error.message().to_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(WebSettings::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn save(&self, settings: &WebSettings) -> io::Result<()> {
        let text = toml::to_string(settings).map_err(io::Error::other)?;
        let _writing = self
            .writing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temporary = self.path.with_extension("toml.tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(HEADER.as_bytes())?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_settings_survive_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(directory.path());
        assert_eq!(
            file.load().unwrap(),
            WebSettings::default(),
            "none saved yet"
        );

        let groups = DeviceGroups::default();
        groups.set(true, false);
        file.save(&WebSettings::current(&groups)).unwrap();
        let text = fs::read_to_string(file.path()).unwrap();
        assert!(text.starts_with("# Written by Agent Speak"), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(file.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let restarted_groups = DeviceGroups::default();
        file.load().unwrap().apply(&restarted_groups);
        assert!(restarted_groups.this_computer() && !restarted_groups.browsers());
    }

    /// History moved to each workspace (design.md §11.3): an earlier
    /// version's setting is read so it can be carried over, then dropped.
    #[test]
    fn an_earlier_server_wide_history_setting_is_read_and_not_written_again() {
        let directory = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(directory.path());
        fs::write(
            file.path(),
            "[history]\nkeep_text = true\nretention_seconds = 604800\n\n[devices]\nbrowsers = false\n",
        )
        .unwrap();
        let saved = file.load().unwrap();
        assert_eq!(
            saved.earlier_history(),
            Some(HistoryPolicy {
                keep_text: true,
                retention_seconds: 604_800
            })
        );
        let groups = DeviceGroups::default();
        saved.apply(&groups);
        file.save(&WebSettings::current(&groups)).unwrap();
        let text = fs::read_to_string(file.path()).unwrap();
        assert!(
            !text.contains("history") && text.contains("browsers = false"),
            "{text}"
        );
        assert_eq!(file.load().unwrap().earlier_history(), None);
    }

    #[test]
    fn a_broken_file_is_reported_not_guessed() {
        let directory = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(directory.path());
        fs::write(file.path(), "[history]\nkeep_txt = true\n").unwrap();
        assert!(file.load().unwrap_err().contains("keep_txt"));
    }
}
