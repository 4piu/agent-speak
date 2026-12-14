use std::path::PathBuf;

use clap::ValueEnum;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::playback::PLAYBACK_STATUS_RETENTION_ITEMS;

pub const SCHEMA_VERSION: u32 = 2;
pub const MAXIMUM_AUDIO_CUES: usize = 256;
pub const MAXIMUM_QUEUE_ITEMS: usize = 1_024;
pub const DEFAULT_MAXIMUM_MIX_STREAMS: usize = 2;
pub const MAXIMUM_MIX_STREAMS: usize = 32;
pub const MAXIMUM_TEXT_CHARACTERS: usize = 10_000;

/// An Agent Speak profile as represented in TOML.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    pub schema_version: u32,
    pub profile_name: String,
    pub permissions: PermissionsConfig,
    pub playback: PlaybackConfig,
    pub outputs: OutputsConfig,
    pub tts: TtsConfig,
    pub logging: LoggingConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_cues: Vec<AudioCueConfig>,
}

/// The audio outputs of the machine Agent Speak runs on, each a device that
/// agents address by name or tag. Browser devices come
/// from the web UI, not the profile.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutputsConfig {
    /// May be empty, for a server with no speakers of its own.
    pub devices: Vec<ServerOutputConfig>,
    /// Where agents play when a call names no device or tag: the first
    /// entry that can play now. Empty: a call must say where.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_order: Vec<crate::devices::Selector>,
}

/// With no outputs named, the OS's default output at startup is switched
/// on; everything else is discovered, switched off.
impl Default for OutputsConfig {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            default_order: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerOutputConfig {
    /// The ID agents use.
    pub name: String,
    /// A display name; agents may use it too. Defaults to the OS's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub kind: ServerOutputKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Outputs are discovered on the host; an entry here only overrides one.
    /// Listing an output switches it on unless this says
    /// otherwise; unlisted hardware stays off.
    #[serde(default = "enabled_by_default", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServerOutputKind {
    /// No longer names a device: agents name real outputs. Accepted so older
    /// profiles still load; ignored, with a notice at startup.
    SystemDefault,
    /// One specific output, by its platform identity.
    Device,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsConfig {
    pub arbitrary_text: bool,
    /// Removed (2026-12-12): playing any local file an agent names. Kept
    /// so existing profiles with `false` still load; `true` is refused.
    #[serde(default, skip_serializing)]
    pub arbitrary_local_audio: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackConfig {
    pub minimum_gain: f64,
    pub maximum_gain: f64,
    pub default_gain: f64,
    pub default_concurrency: ConcurrencyMode,
    pub allowed_concurrency: Vec<ConcurrencyMode>,
    pub maximum_queue_items: usize,
    #[serde(default = "default_maximum_mix_streams")]
    pub maximum_mix_streams: usize,
    /// Zero disables the decoded-duration limit.
    #[serde(default)]
    pub maximum_audio_seconds: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyMode {
    Enqueue,
    Interrupt,
    Mix,
}

const fn default_maximum_mix_streams() -> usize {
    DEFAULT_MAXIMUM_MIX_STREAMS
}

#[derive(Clone, Debug, Serialize)]
pub struct TtsConfig {
    pub enabled: bool,
    #[serde(flatten)]
    pub provider: TtsProvider,
    pub maximum_characters: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TtsProvider {
    System(SystemTtsConfig),
    Utterpipe(UtterPipeTtsConfig),
}

impl Serialize for TtsProvider {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        #[derive(Serialize)]
        struct SystemProvider<'a> {
            provider: &'static str,
            provider_options: &'a SystemTtsConfig,
        }

        #[derive(Serialize)]
        struct UtterPipeProvider<'a> {
            provider: String,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            audio_deliveries: &'a Vec<AudioDeliveryConfig>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            provider_environment: &'a Vec<String>,
            #[serde(skip_serializing_if = "toml::Table::is_empty")]
            provider_options: &'a toml::Table,
            #[serde(skip_serializing_if = "toml::Table::is_empty")]
            utterance_options: &'a toml::Table,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            agent_utterance_options: &'a Vec<String>,
        }

        match self {
            Self::System(config) => SystemProvider {
                provider: "system",
                provider_options: config,
            }
            .serialize(serializer),
            Self::Utterpipe(config) => UtterPipeProvider {
                provider: format!("utterpipe-{}", config.provider),
                audio_deliveries: &config.audio_deliveries,
                provider_environment: &config.provider_environment,
                provider_options: &config.provider_options,
                utterance_options: &config.utterance_options,
                agent_utterance_options: &config.agent_utterance_options,
            }
            .serialize(serializer),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SystemTtsConfig {
    #[serde(default)]
    pub voice_id: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UtterPipeTtsConfig {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_deliveries: Vec<AudioDeliveryConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_environment: Vec<String>,
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub provider_options: toml::Table,
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub utterance_options: toml::Table,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_utterance_options: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct AudioDeliveryConfig {
    pub mode: String,
    pub format: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTtsConfig {
    enabled: bool,
    maximum_characters: usize,
    provider: String,
    #[serde(default)]
    audio_deliveries: Option<Vec<AudioDeliveryConfig>>,
    #[serde(default)]
    provider_environment: Option<Vec<String>>,
    #[serde(default)]
    provider_options: Option<toml::Table>,
    #[serde(default)]
    utterance_options: Option<toml::Table>,
    #[serde(default)]
    agent_utterance_options: Option<Vec<String>>,
}

impl<'de> Deserialize<'de> for TtsConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawTtsConfig::deserialize(deserializer)?;
        let provider = match raw.provider.as_str() {
            "system" => {
                if raw.provider_environment.is_some()
                    || raw.utterance_options.is_some()
                    || raw.audio_deliveries.is_some()
                    || raw.agent_utterance_options.is_some()
                {
                    return Err(D::Error::custom(
                        "external-provider fields are not allowed for the system TTS provider",
                    ));
                }
                let options = raw.provider_options.unwrap_or_default();
                let config = SystemTtsConfig::deserialize(toml::Value::Table(options))
                    .map_err(D::Error::custom)?;
                TtsProvider::System(config)
            }
            name if name.starts_with("utterpipe-") => TtsProvider::Utterpipe(UtterPipeTtsConfig {
                provider: name["utterpipe-".len()..].to_owned(),
                audio_deliveries: raw.audio_deliveries.unwrap_or_default(),
                provider_environment: raw.provider_environment.unwrap_or_default(),
                provider_options: raw.provider_options.unwrap_or_default(),
                utterance_options: raw.utterance_options.unwrap_or_default(),
                agent_utterance_options: raw.agent_utterance_options.unwrap_or_default(),
            }),
            _ => {
                return Err(D::Error::custom(
                    "provider must be 'system' or an 'utterpipe-<slug>' executable name",
                ));
            }
        };
        Ok(Self {
            enabled: raw.enabled,
            provider,
            maximum_characters: raw.maximum_characters,
        })
    }
}

impl TtsConfig {
    pub fn system_voice_id(&self) -> Option<&str> {
        match &self.provider {
            TtsProvider::System(config) => Some(&config.voice_id),
            TtsProvider::Utterpipe(_) => None,
        }
    }

    pub fn utterpipe(&self) -> Option<&UtterPipeTtsConfig> {
        match &self.provider {
            TtsProvider::System(_) => None,
            TtsProvider::Utterpipe(config) => Some(config),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoggingConfig {
    pub level: LogLevel,
    pub history_enabled: bool,
    #[serde(default)]
    pub history_path: Option<PathBuf>,
    pub history_include_spoken_text: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lower")]
pub enum LogLevel {
    Error,
    Warning,
    Info,
    Debug,
    Trace,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AudioCueConfig {
    pub id: String,
    pub kind: AudioCueKind,
    #[serde(default)]
    pub source: Option<PathBuf>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub description: String,
    pub default_gain: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioCueKind {
    AudioFile,
    Speech,
}

/// Sanitized, model-visible capability projection.
#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EffectiveCapabilities {
    pub schema_version: u32,
    pub profile_name: String,
    pub tools: Vec<String>,
    pub permissions: EffectivePermissions,
    pub audio_cues_available: bool,
    pub audio: AudioCapabilities,
    /// The devices the caller may address, with whether each is listening.
    pub devices: Vec<DeviceSummary>,
    pub playback: PlaybackCapabilities,
    pub tts: TtsCapabilities,
    pub history_enabled: bool,
    /// Where a call that names no device or tag plays, in order. Empty:
    /// a call must say where.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub default_order: Vec<crate::devices::Selector>,
    /// The workspace this call acts in, on a web server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceSummary>,
    /// On the plain address: the workspaces this agent may name with the
    /// `workspace` argument.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<WorkspaceSummary>,
}

/// A workspace as agents see it.
#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSummary {
    /// What `workspace` takes; fixed.
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// A device as agents see it: the user's chosen name and tags, never a
/// hardware identity or an address.
#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeviceSummary {
    /// What `device` takes; stable.
    pub id: String,
    /// The display name; `device` takes this too.
    pub name: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EffectivePermissions {
    pub arbitrary_text: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AudioCapabilities {
    pub formats: Vec<String>,
}

#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlaybackCapabilities {
    pub minimum_gain: f64,
    pub maximum_gain: f64,
    pub default_gain: f64,
    pub default_concurrency: ConcurrencyMode,
    pub allowed_concurrency: Vec<ConcurrencyMode>,
    pub maximum_queue_items: usize,
    pub maximum_mix_streams: usize,
    pub maximum_audio_seconds: u64,
    pub status_retention_items: usize,
}

#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TtsCapabilities {
    pub enabled: bool,
    pub maximum_characters: usize,
}

/// Sanitized entry returned by the audio-cue-list tool.
#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioCueSummary {
    pub id: String,
    pub kind: AudioCueKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub default_gain: f64,
}

impl ProfileConfig {
    pub fn derive_capabilities(&self) -> EffectiveCapabilities {
        let has_audio_cues = !self.audio_cues.is_empty();
        let arbitrary_text = self.permissions.arbitrary_text && self.tts.enabled;

        let mut tools = vec![
            "cancel_playback".to_owned(),
            "get_audio_capabilities".to_owned(),
            "get_playback_status".to_owned(),
        ];
        if has_audio_cues {
            tools.extend(["list_audio_cues".to_owned(), "play_audio_cue".to_owned()]);
        }
        if arbitrary_text {
            tools.push("speak_text".to_owned());
        }

        EffectiveCapabilities {
            schema_version: self.schema_version,
            profile_name: self.profile_name.clone(),
            tools,
            permissions: EffectivePermissions { arbitrary_text },
            audio_cues_available: has_audio_cues,
            audio: AudioCapabilities {
                formats: ["wav", "mp3", "flac", "ogg_vorbis"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            },
            // Server outputs are always ready; the MCP server replaces this
            // with the live list, browser devices included.
            devices: self
                .outputs
                .devices
                .iter()
                .filter(|output| output.enabled && output.kind == ServerOutputKind::Device)
                .map(|output| DeviceSummary {
                    id: output.name.clone(),
                    name: output.label.clone().unwrap_or_else(|| output.name.clone()),
                    tags: output.tags.clone(),
                })
                .collect(),
            playback: PlaybackCapabilities {
                minimum_gain: self.playback.minimum_gain,
                maximum_gain: self.playback.maximum_gain,
                default_gain: self.playback.default_gain,
                default_concurrency: self.playback.default_concurrency,
                allowed_concurrency: self.playback.allowed_concurrency.clone(),
                maximum_queue_items: self.playback.maximum_queue_items,
                maximum_mix_streams: self.playback.maximum_mix_streams,
                maximum_audio_seconds: self.playback.maximum_audio_seconds,
                status_retention_items: PLAYBACK_STATUS_RETENTION_ITEMS,
            },
            tts: TtsCapabilities {
                enabled: self.tts.enabled,
                maximum_characters: self.tts.maximum_characters,
            },
            history_enabled: self.logging.history_enabled,
            default_order: self.outputs.default_order.clone(),
            workspace: None,
            workspaces: Vec::new(),
        }
    }

    pub fn audio_cue_summaries(&self) -> Vec<AudioCueSummary> {
        self.audio_cues
            .iter()
            .map(|cue| AudioCueSummary {
                id: cue.id.clone(),
                kind: cue.kind,
                description: (!cue.description.is_empty()).then(|| cue.description.clone()),
                default_gain: cue.default_gain,
            })
            .collect()
    }
}
