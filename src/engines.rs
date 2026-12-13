//! Our UtterPipe engines, installed from Settings.
//!
//! The browser only names an engine. Which versions exist, where they're
//! downloaded from and what they must hash to are built into Agent Speak
//! ([`MANIFEST`]); a download that doesn't match is deleted and never run.
//! An engine verifies its own models' hashes, so this pins the whole chain.
//!
//! Layout, inside the data directory (`0700`):
//!
//! ```text
//! engines/<slug>/<version>/utterpipe-<slug>   one directory per version
//! engines/<slug>/current                      the version in use
//! ```
//!
//! A new version is checked (started, and its protocol confirmed) before
//! `current` switches to it; the old one is kept until then.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use sha2::{Digest, Sha256};

use crate::provider::{Client, SessionKind};

/// Where release archives are downloaded from.
const RELEASES: &str = "https://github.com";
/// The UtterPipe protocol major the engines must speak.
const PROTOCOL_MAJOR: u64 = 2;
const CURRENT: &str = "current";

/// One engine and the version of it this Agent Speak installs.
#[derive(Debug)]
pub struct EngineRelease {
    /// `utterpipe-<slug>`: the executable, the repository and the provider
    /// slug in a profile.
    pub slug: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    /// One archive per platform it's built for.
    pub assets: &'static [Asset],
}

/// A release archive: `utterpipe-<slug>-v<version>-<target>.tar.gz`
/// (`.zip` on Windows).
#[derive(Debug)]
pub struct Asset {
    pub target: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// The engines Agent Speak can install. Updating a version or a hash means
/// a new Agent Speak release.
pub const MANIFEST: &[EngineRelease] = &[
    EngineRelease {
        slug: "espeak-ng",
        name: "eSpeak NG",
        version: "0.2.0",
        assets: &[
            Asset {
                target: "aarch64-apple-darwin",
                sha256: "7d8fb9056639d636831a1fcb8989c62506a52d540999fe43716acfcb4bda643f",
                size: 10_283_503,
            },
            Asset {
                target: "aarch64-unknown-linux-gnu",
                sha256: "9b254367434420e3f307731ee7b10322c1dddbf4da8487bbad319fb6e40ffb75",
                size: 10_190_821,
            },
            Asset {
                target: "x86_64-apple-darwin",
                sha256: "cfbd7e8496ff057a3eec1217e582e497c912d177f2449ce2dcaa83ad5a4bbecc",
                size: 10_204_828,
            },
            Asset {
                target: "x86_64-pc-windows-msvc",
                sha256: "23849905800aa10c0cb5d530c4c51060fdacefbcf4c1997022d9c6080ada9b67",
                size: 10_413_693,
            },
            Asset {
                target: "x86_64-unknown-linux-gnu",
                sha256: "a85a1f86bf9665b1318b06b250d354435282a92446974da064235a463c541435",
                size: 10_260_417,
            },
        ],
    },
    EngineRelease {
        slug: "pocket-tts",
        name: "Pocket TTS",
        version: "0.3.1",
        assets: &[
            Asset {
                target: "aarch64-apple-darwin",
                sha256: "55651550430d26775fd8b92cad522032e908919496c67bac857c2ffc6fa9ac69",
                size: 5_771_412,
            },
            Asset {
                target: "x86_64-apple-darwin",
                sha256: "8e2eebe7d649ad588ddb835a410f6091556e0a67da1e8104fbed95a5977e925a",
                size: 6_528_834,
            },
            Asset {
                target: "x86_64-pc-windows-msvc",
                sha256: "42485650d05074a23f8fec74053b53e75247c7351fb226088912142fa0f1f9ed",
                size: 6_726_775,
            },
            Asset {
                target: "x86_64-unknown-linux-gnu",
                sha256: "5bf099845019dc6f03432fd7930378027735f557689a8736e0c5e64fdc28e26b",
                size: 6_836_152,
            },
        ],
    },
    EngineRelease {
        slug: "openai-http",
        name: "OpenAI-compatible",
        version: "0.2.0",
        assets: &[
            Asset {
                target: "aarch64-apple-darwin",
                sha256: "dbc291c1d09e3aaba2c5ce3a912511ea9d832f4a0bc4928246a6f9c3592ba039",
                size: 2_531_434,
            },
            Asset {
                target: "aarch64-unknown-linux-gnu",
                sha256: "03a3e1522e82412b751963d9b3316a0e77f8d7719701b1af84b0943515196fc2",
                size: 2_526_629,
            },
            Asset {
                target: "x86_64-apple-darwin",
                sha256: "e5466e2b4bfaa1fb351b88735087f9de0de194f68f0c8147b7e5b74b9b0871ca",
                size: 2_722_646,
            },
            Asset {
                target: "x86_64-pc-windows-msvc",
                sha256: "fd523a6c5a37218d1d55f6963f3ccedb28e86dcc20ed71b883550cf63758a2e5",
                size: 2_566_811,
            },
            Asset {
                target: "x86_64-unknown-linux-gnu",
                sha256: "c25748d72f4dfca7cba2e9f3d95e9909ec1c2a7590102b1169ba5b6d223802d4",
                size: 2_782_539,
            },
        ],
    },
];

/// The platform release archives are built for, if engines are built for it.
pub const TARGET: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("x86_64-unknown-linux-gnu")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some("aarch64-unknown-linux-gnu")
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("aarch64-apple-darwin")
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Some("x86_64-apple-darwin")
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some("x86_64-pc-windows-msvc")
} else {
    None
};

pub fn release(slug: &str) -> Option<&'static EngineRelease> {
    MANIFEST.iter().find(|release| release.slug == slug)
}

impl EngineRelease {
    /// This platform's archive, if there is one.
    pub fn asset(&self) -> Option<&'static Asset> {
        let target = TARGET?;
        self.assets.iter().find(|asset| asset.target == target)
    }

    fn archive_name(&self, asset: &Asset) -> String {
        let extension = if asset.target.contains("windows") {
            "zip"
        } else {
            "tar.gz"
        };
        format!(
            "utterpipe-{}-v{}-{}.{extension}",
            self.slug, self.version, asset.target
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no engine `{0}`")]
    Unknown(String),
    #[error("{0} isn't built for this platform")]
    NotForThisPlatform(&'static str),
    #[error("download failed: {0}")]
    Download(String),
    #[error("the download didn't match the hash Agent Speak expects, so it was deleted")]
    Mismatch,
    #[error("the archive couldn't be unpacked: {0}")]
    Archive(String),
    #[error("the engine didn't start: {0}")]
    Check(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Download progress: bytes so far, of the archive's size.
pub type Progress<'a> = &'a dyn Fn(u64, u64);

/// The one model Pocket TTS 0.3 speaks with (its SPEC, provider options).
pub const POCKET_TTS_MODEL: &str = "pocket-tts-english-2026-04-q8";

/// Server-wide engine settings, edited in Settings › Engines.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct EngineSettings {
    #[serde(
        default,
        rename = "openai-http",
        skip_serializing_if = "Option::is_none"
    )]
    pub openai: Option<OpenAiEndpoint>,
    #[serde(
        default,
        rename = "pocket-tts",
        skip_serializing_if = "Option::is_none"
    )]
    pub pocket: Option<PocketSettings>,
}

/// Pocket TTS: the Hugging Face access token its model download needs
/// (the model is gated behind Kyutai's agreement).
#[derive(Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct PocketSettings {
    pub hf_token: String,
}

impl std::fmt::Debug for PocketSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PocketSettings { hf_token: … }")
    }
}

/// Where the OpenAI-compatible engine sends speech.
#[derive(Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAiEndpoint {
    /// Ends in `/v1`.
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

impl OpenAiEndpoint {
    /// An endpoint as typed in Settings, checked the way the engine will
    /// (its SPEC): HTTPS, or plain HTTP only to a loopback IP literal;
    /// ending in `/v1`; no credentials in the URL. A blank key keeps
    /// `saved_key`.
    pub fn checked(
        base_url: &str,
        model: &str,
        api_key: &str,
        saved_key: Option<String>,
    ) -> Result<Self, String> {
        let base_url = base_url.trim().trim_end_matches('/');
        let (secure, rest) = if let Some(rest) = base_url.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = base_url.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err("The URL starts with https:// (or http:// on this computer).".into());
        };
        let authority = rest.split('/').next().unwrap_or_default();
        if authority.is_empty() || authority.contains('@') || base_url.contains(['?', '#']) {
            return Err("That URL isn't usable.".into());
        }
        if !base_url.ends_with("/v1") {
            return Err("The URL ends in /v1.".into());
        }
        if !secure {
            let host = authority
                .rsplit_once(':')
                .filter(|(host, port)| !port.contains(']') && !host.is_empty())
                .map_or(authority, |(host, _)| host);
            let host = host.trim_start_matches('[').trim_end_matches(']');
            let loopback = host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback());
            if !loopback {
                return Err("Plain http:// only to 127.0.0.1 or [::1]; use https://.".into());
            }
        }
        let model = model.trim();
        if model.is_empty() || model.len() > 200 || model.chars().any(char::is_control) {
            return Err("Name the model, such as tts-1.".into());
        }
        let api_key = api_key.trim();
        let api_key = if api_key.is_empty() {
            saved_key
        } else if api_key.chars().any(char::is_control) || api_key.len() > 4096 {
            return Err("That key isn't usable.".into());
        } else {
            Some(api_key.to_owned())
        };
        Ok(Self {
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            api_key,
        })
    }

    /// The host and port, for Settings' summary line.
    pub fn host(&self) -> &str {
        self.base_url
            .split_once("://")
            .map_or(self.base_url.as_str(), |(_, rest)| rest)
            .split('/')
            .next()
            .unwrap_or_default()
    }
}

impl std::fmt::Debug for OpenAiEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenAiEndpoint")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "…"))
            .finish()
    }
}

static SETTINGS: std::sync::RwLock<EngineSettings> = std::sync::RwLock::new(EngineSettings {
    openai: None,
    pocket: None,
});

/// The engine settings speech uses from now on.
pub fn set_settings(settings: EngineSettings) {
    *SETTINGS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
}

pub fn settings() -> EngineSettings {
    SETTINGS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// What a workspace's voice comes to: the engine's start options and the
/// options each utterance carries. eSpeak NG and
/// OpenAI-compatible take the voice per utterance; Pocket TTS fixes it
/// when it starts, so each Pocket voice is its own process.
pub fn engine_voice(
    voice: &crate::store::WorkspaceVoice,
    settings: &EngineSettings,
) -> Result<crate::playback::EngineVoice, String> {
    let table = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), toml::Value::from(*value)))
            .collect::<toml::Table>()
    };
    let (provider_options, utterance_options) = match voice.engine.as_str() {
        "espeak-ng" => (toml::Table::new(), table(&[("voice", &voice.voice)])),
        "openai-http" => {
            let endpoint = settings
                .openai
                .as_ref()
                .ok_or("set the OpenAI-compatible endpoint in Settings › Engines")?;
            let mut provider =
                table(&[("base_url", &endpoint.base_url), ("model", &endpoint.model)]);
            // Only a loopback IP literal may be plain HTTP (its SPEC).
            if endpoint.base_url.starts_with("https://") {
                provider.insert("transport".into(), "remote_https".into());
            }
            if let Some(key) = &endpoint.api_key {
                provider.insert("api_key".into(), key.as_str().into());
            }
            (provider, table(&[("voice", &voice.voice)]))
        }
        "pocket-tts" => (
            table(&[("model", POCKET_TTS_MODEL), ("voice", &voice.voice)]),
            toml::Table::new(),
        ),
        other => return Err(format!("{other} isn't an engine Agent Speak installs")),
    };
    Ok(crate::playback::EngineVoice {
        engine: voice.engine.clone(),
        provider_options,
        utterance_options,
    })
}

/// One voice an engine offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineVoiceChoice {
    /// What the workspace stores (`WorkspaceVoice::voice`).
    pub id: String,
    pub name: String,
}

/// The voices OpenAI's speech API offers; the engine has no catalog, and
/// compatible servers commonly accept these names.
const OPENAI_VOICES: &[&str] = &[
    "alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse",
];

static VOICE_CACHE: std::sync::Mutex<Vec<(String, Vec<EngineVoiceChoice>)>> =
    std::sync::Mutex::new(Vec::new());

/// The voices an installed engine offers, in its catalog's order. eSpeak
/// NG's built-in list is read once per version; Pocket TTS's installed
/// voices are read each time, as installing one changes them.
pub fn voices(slug: &str) -> Result<Vec<EngineVoiceChoice>, String> {
    if slug == "openai-http" {
        return Ok(OPENAI_VOICES
            .iter()
            .map(|voice| EngineVoiceChoice {
                id: (*voice).to_owned(),
                name: (*voice).to_owned(),
            })
            .collect());
    }
    let version = installed()
        .and_then(|engines| engines.version(slug))
        .ok_or_else(|| format!("{slug} isn't installed"))?;
    let cache_key = format!("{slug} {version}");
    let cached = slug == "espeak-ng";
    if cached
        && let Some((_, voices)) = VOICE_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|(key, _)| *key == cache_key)
    {
        return Ok(voices.clone());
    }
    let tts = crate::config::TtsConfig {
        enabled: true,
        provider: crate::config::TtsProvider::Utterpipe(crate::config::UtterPipeTtsConfig {
            provider: slug.to_owned(),
            audio_deliveries: Vec::new(),
            provider_environment: Vec::new(),
            provider_options: toml::Table::new(),
            utterance_options: toml::Table::new(),
            agent_utterance_options: Vec::new(),
        }),
        maximum_characters: 1,
    };
    let catalog = crate::provider::list_engine_catalog(
        &tts,
        "voices",
        crate::provider::CatalogScope::Installed,
        false,
    )
    .map_err(|error| error.to_string())?;
    let voices: Vec<EngineVoiceChoice> = catalog["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            // A voice item sets `voice`, per utterance or at start.
            let id = ["utterance_options_patch", "provider_options_patch"]
                .iter()
                .find_map(|patch| item[*patch]["voice"].as_str())?;
            Some(EngineVoiceChoice {
                id: id.to_owned(),
                name: item["name"].as_str().unwrap_or(id).to_owned(),
            })
        })
        .collect();
    if cached {
        VOICE_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((cache_key, voices.clone()));
    }
    Ok(voices)
}

/// Where Kyutai's agreement for the Pocket TTS model is accepted.
pub const POCKET_TTS_AGREEMENT: &str = "https://huggingface.co/kyutai/pocket-tts";

/// Pocket TTS's model and voices, as its catalogs list them.
#[derive(Clone, Debug, Default)]
pub struct PocketStatus {
    pub model_installed: bool,
    /// Bytes to download for the model.
    pub model_bytes: u64,
    pub voices: Vec<PocketVoice>,
}

#[derive(Clone, Debug)]
pub struct PocketVoice {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub bytes: u64,
    pub license_id: String,
    pub license_url: String,
}

static POCKET_STATUS: std::sync::Mutex<Option<PocketStatus>> = std::sync::Mutex::new(None);

fn pocket_tts(voice: Option<&str>) -> crate::config::TtsConfig {
    let mut options = toml::Table::new();
    options.insert("model".into(), POCKET_TTS_MODEL.into());
    if let Some(voice) = voice {
        options.insert("voice".into(), voice.into());
    }
    crate::config::TtsConfig {
        enabled: true,
        provider: crate::config::TtsProvider::Utterpipe(crate::config::UtterPipeTtsConfig {
            provider: "pocket-tts".into(),
            audio_deliveries: Vec::new(),
            provider_environment: Vec::new(),
            provider_options: options,
            utterance_options: toml::Table::new(),
            agent_utterance_options: Vec::new(),
        }),
        maximum_characters: 1,
    }
}

/// Pocket TTS's model and voices; read once, again after a change.
pub fn pocket_status() -> Result<PocketStatus, String> {
    if let Some(status) = POCKET_STATUS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
    {
        return Ok(status);
    }
    let tts = pocket_tts(None);
    let catalog = |id: &str| {
        crate::provider::list_engine_catalog(&tts, id, crate::provider::CatalogScope::All, false)
            .map_err(|error| error.to_string())
    };
    let models = catalog("models")?;
    let voices = catalog("voices")?;
    let model = models["items"].get(0).cloned().unwrap_or_default();
    let status = PocketStatus {
        model_installed: model["status"] == "installed",
        model_bytes: model["download_bytes"].as_u64().unwrap_or_default(),
        voices: voices["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                Some(PocketVoice {
                    id: item["id"].as_str()?.to_owned(),
                    name: item["name"].as_str().unwrap_or_default().to_owned(),
                    installed: item["status"] == "installed",
                    bytes: item["download_bytes"].as_u64().unwrap_or_default(),
                    license_id: item["license"]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    license_url: item["license"]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                })
            })
            .collect(),
    };
    *POCKET_STATUS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(status.clone());
    Ok(status)
}

/// Read Pocket TTS's model and voices again next time.
pub fn forget_pocket_status() {
    *POCKET_STATUS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Download Pocket TTS's model (if missing) and `voices`, one prepare each,
/// accepting `licenses`; `step` is told each one done. Setting `stop` ends
/// the download in progress, discarding it, and skips the rest; what
/// finished before stays installed.
pub fn pocket_setup(
    voices: &[String],
    licenses: &[String],
    stop: &std::sync::atomic::AtomicBool,
    mut step: impl FnMut(usize),
) -> Result<(), String> {
    let token = settings().pocket.map(|pocket| pocket.hf_token);
    let values: Vec<(&str, &str)> = token
        .as_deref()
        .map(|token| ("HF_TOKEN", token))
        .into_iter()
        .collect();
    let mut targets: Vec<Option<&str>> = voices.iter().map(|voice| Some(voice.as_str())).collect();
    if targets.is_empty() {
        targets.push(None);
    }
    let result = targets.iter().enumerate().try_for_each(|(done, voice)| {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("stopped".to_owned());
        }
        crate::provider::prepare_engine(&pocket_tts(*voice), licenses, &values, stop)
            .map_err(|error| error.to_string())?;
        step(done + 1);
        Ok(())
    });
    forget_pocket_status();
    result
}

/// Remove an installed Pocket TTS voice (its processes already stopped).
pub fn pocket_remove_voice(voice: &str) -> Result<(), String> {
    let result =
        crate::provider::remove_engine_artifacts(&pocket_tts(None), &[format!("voice:{voice}")])
            .map(|_| ())
            .map_err(|error| error.to_string());
    forget_pocket_status();
    result
}

/// The voice a workspace gets on choosing `slug`.
pub fn default_voice(slug: &str, voices: &[EngineVoiceChoice]) -> Option<String> {
    let preferred = match slug {
        "espeak-ng" => "gmw/en",
        "openai-http" => "alloy",
        _ => "",
    };
    voices
        .iter()
        .find(|voice| voice.id == preferred)
        .or_else(|| voices.first())
        .map(|voice| voice.id.clone())
}

static INSTALLED: OnceLock<Engines> = OnceLock::new();

/// Use engines installed in this data directory (web mode). Installed
/// engines take precedence over ones found beside Agent Speak or on PATH.
pub fn use_data_dir(data_dir: &Path) -> &'static Engines {
    INSTALLED.get_or_init(|| Engines::new(data_dir))
}

/// The installed engines, once [`use_data_dir`] has been called.
pub fn installed() -> Option<&'static Engines> {
    INSTALLED.get()
}

/// Engines installed in a data directory.
#[derive(Clone, Debug)]
pub struct Engines {
    root: PathBuf,
    releases: Arc<str>,
}

impl Engines {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("engines"),
            releases: RELEASES.into(),
        }
    }

    #[cfg(all(test, unix))]
    fn from(data_dir: &Path, releases: &str) -> Self {
        Self {
            root: data_dir.join("engines"),
            releases: releases.into(),
        }
    }

    /// The installed version of an engine, if any.
    pub fn version(&self, slug: &str) -> Option<String> {
        let version = fs::read_to_string(self.root.join(slug).join(CURRENT)).ok()?;
        let version = version.trim();
        self.executable_in(slug, version)
            .is_file()
            .then(|| version.to_owned())
    }

    /// The installed engine's executable, if any.
    pub fn executable(&self, slug: &str) -> Option<PathBuf> {
        let version = self.version(slug)?;
        Some(self.executable_in(slug, &version))
    }

    fn executable_in(&self, slug: &str, version: &str) -> PathBuf {
        let file = if cfg!(windows) {
            format!("utterpipe-{slug}.exe")
        } else {
            format!("utterpipe-{slug}")
        };
        self.root.join(slug).join(version).join(file)
    }

    /// Install (or update to) the manifest's version of an engine.
    pub fn install(&self, slug: &str, progress: Progress<'_>) -> Result<(), EngineError> {
        let release = release(slug).ok_or_else(|| EngineError::Unknown(slug.to_owned()))?;
        self.install_release(release, progress)
    }

    fn install_release(
        &self,
        release: &EngineRelease,
        progress: Progress<'_>,
    ) -> Result<(), EngineError> {
        let asset = release
            .asset()
            .ok_or(EngineError::NotForThisPlatform(release.name))?;
        let home = self.root.join(release.slug);
        private_dir(&self.root)?;
        private_dir(&home)?;
        let name = release.archive_name(asset);
        let url = format!(
            "{}/4piu/utterpipe-{}/releases/download/v{}/{name}",
            self.releases, release.slug, release.version
        );
        let archive = home.join(format!(".download-{}", release.version));
        let staging = home.join(format!(".staging-{}", release.version));
        let installed = home.join(release.version);
        let result = (|| {
            download(&url, &archive, asset, progress)?;
            remove_dir(&staging)?;
            unpack(&archive, &staging, asset.target.contains("windows"))?;
            // Archives hold one top directory, named like the archive.
            let top = name
                .trim_end_matches(".tar.gz")
                .trim_end_matches(".zip")
                .to_owned();
            let unpacked = staging.join(&top);
            if !unpacked.is_dir() {
                return Err(EngineError::Archive(format!("no `{top}` directory")));
            }
            if self.version(release.slug).as_deref() != Some(release.version) {
                remove_dir(&installed)?;
            }
            if !installed.exists() {
                fs::rename(&unpacked, &installed)?;
            }
            check(
                &self.executable_in(release.slug, release.version),
                release.slug,
            )
        })();
        let _ = fs::remove_file(&archive);
        let _ = remove_dir(&staging);
        if let Err(error) = result {
            if self.version(release.slug).as_deref() != Some(release.version) {
                let _ = remove_dir(&installed);
            }
            return Err(error);
        }
        // Switch, then drop the versions no longer in use.
        let pointer = home.join(format!(".{CURRENT}"));
        fs::write(&pointer, release.version)?;
        fs::rename(&pointer, home.join(CURRENT))?;
        for entry in fs::read_dir(&home)? {
            let entry = entry?;
            let file_name = entry.file_name();
            if entry.file_type()?.is_dir() && file_name != release.version {
                let _ = remove_dir(&entry.path());
            }
        }
        Ok(())
    }

    /// Remove an installed engine (its models stay with the engine's own
    /// data until removed there).
    pub fn remove(&self, slug: &str) -> Result<(), EngineError> {
        if release(slug).is_none() {
            return Err(EngineError::Unknown(slug.to_owned()));
        }
        remove_dir(&self.root.join(slug))?;
        Ok(())
    }
}

/// A directory only this user can open (the data directory refuses
/// anything else, store.rs).
pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Download to `to`, refusing anything larger than expected, and keep it
/// only if its SHA-256 matches.
fn download(
    url: &str,
    to: &Path,
    asset: &Asset,
    progress: Progress<'_>,
) -> Result<(), EngineError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .tls_config(
            // The system's trust store; the hash, not TLS, vouches for
            // the file.
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(provider)
                .build(),
        )
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| EngineError::Download(error.to_string()))?;
    let mut body = response
        .body_mut()
        .with_config()
        .limit(asset.size + 1)
        .reader();
    let mut file = fs::File::create(to)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let read = body
            .read(&mut buffer)
            .map_err(|error| EngineError::Download(error.to_string()))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > asset.size {
            drop(file);
            let _ = fs::remove_file(to);
            return Err(EngineError::Mismatch);
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
        progress(total, asset.size);
    }
    file.sync_all()?;
    drop(file);
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if total != asset.size || !digest.eq_ignore_ascii_case(asset.sha256) {
        let _ = fs::remove_file(to);
        return Err(EngineError::Mismatch);
    }
    Ok(())
}

/// Unpack inside `into`; entries that would land outside it are refused.
fn unpack(archive: &Path, into: &Path, zip: bool) -> Result<(), EngineError> {
    private_dir(into)?;
    let file = fs::File::open(archive)?;
    if zip {
        let mut zip =
            zip::ZipArchive::new(file).map_err(|error| EngineError::Archive(error.to_string()))?;
        zip.extract(into)
            .map_err(|error| EngineError::Archive(error.to_string()))?;
        return Ok(());
    }
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(false);
    for entry in tar
        .entries()
        .map_err(|error| EngineError::Archive(error.to_string()))?
    {
        let mut entry = entry.map_err(|error| EngineError::Archive(error.to_string()))?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            return Err(EngineError::Archive("only files and directories".into()));
        }
        let executable = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
        if !entry
            .unpack_in(into)
            .map_err(|error| EngineError::Archive(error.to_string()))?
        {
            return Err(EngineError::Archive("an entry outside the archive".into()));
        }
        // Private, like everything in the data directory.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = into.join(
                entry
                    .path()
                    .map_err(|error| EngineError::Archive(error.to_string()))?,
            );
            let mode = if kind.is_dir() || executable {
                0o700
            } else {
                0o600
            };
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = executable;
    }
    Ok(())
}

/// Start the engine and confirm it speaks the protocol this Agent Speak
/// does.
fn check(executable: &Path, slug: &str) -> Result<(), EngineError> {
    let client = Client::spawn(executable, slug, SessionKind::Inspect, &[])
        .map_err(|error| EngineError::Check(error.to_string()))?;
    let major = client.info.protocol_version;
    let _ = client.shutdown();
    if major != PROTOCOL_MAJOR {
        return Err(EngineError::Check(format!(
            "it speaks UtterPipe protocol {major}, not {PROTOCOL_MAJOR}"
        )));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use crate::store::WorkspaceVoice;

    fn voice(engine: &str, voice: &str) -> WorkspaceVoice {
        WorkspaceVoice {
            engine: engine.into(),
            voice: voice.into(),
        }
    }

    /// eSpeak NG and OpenAI-compatible take the voice per
    /// utterance, so every voice shares one process; Pocket TTS fixes it at
    /// start, so each of its voices is a process of its own.
    #[test]
    fn voices_share_a_process_unless_the_engine_fixes_the_voice_at_start() {
        let settings = EngineSettings {
            openai: Some(OpenAiEndpoint {
                base_url: "https://speech.example/v1".into(),
                model: "tts-1".into(),
                api_key: Some("sk-test".into()),
            }),
            pocket: None,
        };
        let key = |engine: &str, name: &str| {
            engine_voice(&voice(engine, name), &settings)
                .unwrap()
                .process_key()
        };
        assert_eq!(key("espeak-ng", "gmw/en"), key("espeak-ng", "roa/fr"));
        assert_eq!(key("openai-http", "alloy"), key("openai-http", "nova"));
        assert_ne!(key("pocket-tts", "alba"), key("pocket-tts", "marius"));

        let espeak = engine_voice(&voice("espeak-ng", "roa/fr"), &settings).unwrap();
        assert_eq!(espeak.utterance_options["voice"].as_str(), Some("roa/fr"));
        let pocket = engine_voice(&voice("pocket-tts", "alba"), &settings).unwrap();
        assert_eq!(pocket.provider_options["voice"].as_str(), Some("alba"));
        assert_eq!(
            pocket.provider_options["model"].as_str(),
            Some(POCKET_TTS_MODEL)
        );
        // A remote endpoint needs the HTTPS transport (the engine's SPEC).
        let openai = engine_voice(&voice("openai-http", "nova"), &settings).unwrap();
        assert_eq!(
            openai.provider_options["transport"].as_str(),
            Some("remote_https")
        );
        assert_eq!(openai.provider_options["api_key"].as_str(), Some("sk-test"));
    }

    /// Settings takes an endpoint the engine will accept (its SPEC):
    /// HTTPS, or plain HTTP only to this computer; `/v1`; no credentials
    /// in the URL. A blank key keeps the saved one.
    #[test]
    fn an_endpoint_is_checked_as_the_engine_will_and_keeps_its_key() {
        let check = |url: &str| OpenAiEndpoint::checked(url, "tts-1", "", None);
        assert!(check("https://api.example.com/v1").is_ok());
        assert!(check("http://127.0.0.1:8000/v1/").is_ok());
        assert!(check("http://[::1]:8000/v1").is_ok());
        assert!(check("http://192.168.1.5:8000/v1").is_err());
        assert!(check("http://localhost:8000/v1").is_err());
        assert!(check("https://api.example.com/v2").is_err());
        assert!(check("https://user:pass@api.example.com/v1").is_err());
        assert!(check("ftp://api.example.com/v1").is_err());
        assert!(OpenAiEndpoint::checked("https://a.example/v1", " ", "", None).is_err());

        let kept =
            OpenAiEndpoint::checked("https://a.example/v1", "tts-1", "", Some("sk-old".into()))
                .unwrap();
        assert_eq!(kept.api_key.as_deref(), Some("sk-old"));
        let replaced = OpenAiEndpoint::checked(
            "https://a.example/v1",
            "tts-1",
            "sk-new",
            Some("sk-old".into()),
        )
        .unwrap();
        assert_eq!(replaced.api_key.as_deref(), Some("sk-new"));
        // The key never shows in logs.
        assert!(!format!("{replaced:?}").contains("sk-new"));
    }

    /// The OpenAI-compatible engine can't speak until Settings has its
    /// endpoint; nothing outside our engines is accepted.
    #[test]
    fn a_voice_needs_its_engine_settings_and_one_of_our_engines() {
        let none = EngineSettings::default();
        assert!(engine_voice(&voice("openai-http", "alloy"), &none).is_err());
        assert!(engine_voice(&voice("say", "x"), &none).is_err());
    }

    use std::{
        collections::HashMap,
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };

    use super::*;

    const TARGET_FOR_TESTS: &str = "x86_64-unknown-linux-gnu";

    /// An engine that answers the handshake with a protocol major.
    fn fake_engine(interpreter: &str, major: u64) -> String {
        format!(
            r#"#!{interpreter}
import json, struct, sys
def read_frame(hello=False):
    header = sys.stdin.buffer.read(12 if hello else 16)
    if not header: return None
    size = struct.unpack('>I', header[-4:])[0]
    return json.loads(sys.stdin.buffer.read(size))
def write(value, hello=False):
    payload = json.dumps(value, separators=(',', ':')).encode()
    if hello:
        sys.stdout.buffer.write(b'UTP1' + bytes([1,0,0,0]) + struct.pack('>I', len(payload)) + payload)
    else:
        sys.stdout.buffer.write(b'UTP2' + bytes([1,0,0,0]) + struct.pack('>II', 0, len(payload)) + payload)
    sys.stdout.buffer.flush()
hello = read_frame(True)
schema = {{'$schema':'https://json-schema.org/draft/2020-12/schema','type':'object','additionalProperties':False,'properties':{{}}}}
write({{'kind':'response','id':hello['id'],'result':{{'protocol':'utterpipe.tts','version':{major},'framing':'UTP2','max_slots':{{'synthesis':1}},'provider':{{'slug':'fake','name':'Fake','vendor':'Tests','version':'0.1.0'}},'capabilities':['synthesis'],'audio_deliveries':[{{'mode':'complete','format':'audio/wav;codec=pcm_s16le'}}],'utterance_schema_profile':'utterpipe.utterance-options/1','provider_options_schema':schema,'management_options_schema':schema,'catalogs':[],'import_kinds':[]}}}}, True)
shutdown = read_frame()
if shutdown: write({{'kind':'response','id':shutdown['id'],'result':{{'accepted':True}}}})
"#
        )
    }

    /// A release archive laid out as ours are.
    fn archive(slug: &str, version: &str, engine: &str) -> Vec<u8> {
        let top = format!("utterpipe-{slug}-v{version}-{TARGET_FOR_TESTS}");
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, body, mode) in [
            (format!("utterpipe-{slug}"), engine, 0o755),
            ("LICENSE".to_owned(), "test", 0o644),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            builder
                .append_data(&mut header, format!("{top}/{name}"), body.as_bytes())
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// Serves files by path, like a release host; returns its base URL.
    fn host(files: HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or_default();
                match files.get(path) {
                    Some(body) => {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    None => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });
        base
    }

    fn release_of(slug: &'static str, version: &'static str, bytes: &[u8]) -> EngineRelease {
        EngineRelease {
            slug,
            name: "Fake",
            version,
            assets: Box::leak(Box::new([Asset {
                target: TARGET_FOR_TESTS,
                sha256: Box::leak(sha256(bytes).into_boxed_str()),
                size: bytes.len() as u64,
            }])),
        }
    }

    fn path_of(slug: &str, version: &str) -> String {
        format!(
            "/4piu/utterpipe-{slug}/releases/download/v{version}/utterpipe-{slug}-v{version}-{TARGET_FOR_TESTS}.tar.gz"
        )
    }

    /// A download is used only if it matches the
    /// hash built in, and only after the engine starts and speaks our
    /// protocol; until then the version in use stays in use.
    #[test]
    fn an_engine_is_installed_only_when_its_download_matches_and_it_starts() {
        let _turn = crate::test_support::engine_turn();
        if TARGET != Some(TARGET_FOR_TESTS) {
            return;
        }
        let Some(python) = crate::test_support::python() else {
            return;
        };
        let good_one = archive("fake", "1.0.0", &fake_engine(python, 2));
        let good_two = archive("fake", "2.0.0", &fake_engine(python, 2));
        let old_protocol = archive("fake", "3.0.0", &fake_engine(python, 1));
        let mut files = HashMap::new();
        files.insert(path_of("fake", "1.0.0"), good_one.clone());
        files.insert(path_of("fake", "2.0.0"), good_two.clone());
        files.insert(path_of("fake", "3.0.0"), old_protocol.clone());
        // Served bytes that differ from what the manifest pins.
        files.insert(path_of("fake", "4.0.0"), good_one.clone());
        let base = host(files);
        let data = tempfile::tempdir().unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(data.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let engines = Engines::from(data.path(), &base);
        let quiet = |_: u64, _: u64| {};

        // Installed, in use, and run from the data directory.
        engines
            .install_release(&release_of("fake", "1.0.0", &good_one), &quiet)
            .unwrap();
        assert_eq!(engines.version("fake").as_deref(), Some("1.0.0"));
        // The data directory refuses anything not private (store.rs).
        crate::store::prepare_data_dir(data.path()).unwrap();
        let executable = engines.executable("fake").unwrap();
        assert!(executable.starts_with(data.path().join("engines/fake/1.0.0")));

        // A mismatching download is deleted; 1.0.0 stays in use.
        let tampered = release_of("fake", "4.0.0", b"what the manifest pins");
        assert!(matches!(
            engines.install_release(&tampered, &quiet),
            Err(EngineError::Mismatch)
        ));
        // An engine that doesn't speak our protocol isn't switched to.
        assert!(matches!(
            engines.install_release(&release_of("fake", "3.0.0", &old_protocol), &quiet),
            Err(EngineError::Check(_))
        ));
        assert_eq!(engines.version("fake").as_deref(), Some("1.0.0"));
        let mut left: Vec<String> = fs::read_dir(data.path().join("engines/fake"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["1.0.0", "current"], "nothing else left behind");

        // An update switches over and drops the old version.
        let seen = std::cell::Cell::new(0);
        engines
            .install_release(&release_of("fake", "2.0.0", &good_two), &|done, total| {
                assert!(done <= total);
                seen.set(done);
            })
            .unwrap();
        assert_eq!(seen.get(), good_two.len() as u64);
        assert_eq!(engines.version("fake").as_deref(), Some("2.0.0"));
        assert!(!data.path().join("engines/fake/1.0.0").exists());

        // Removing it leaves nothing.
        fs::create_dir_all(data.path().join("engines/espeak-ng/0.2.0")).unwrap();
        engines.remove("espeak-ng").unwrap();
        assert!(!data.path().join("engines/espeak-ng").exists());
        assert!(matches!(
            engines.remove("../fake"),
            Err(EngineError::Unknown(_))
        ));
    }
}
