//! Policy-shaped MCP tools and request validation.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::{
    ffi::OsString,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
};

#[cfg(target_os = "macos")]
use std::{
    fs::OpenOptions,
    mem::MaybeUninit,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
};

#[cfg(windows)]
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW},
};

use rmcp::{
    RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    activity::{Activity, ActivityItem, ActivityKind, AgentRef},
    config::{
        AudioCueConfig, AudioCueKind, ConcurrencyMode as PolicyConcurrency, EffectiveCapabilities,
        ProfileConfig, TtsProvider, ValidatedConfig, WorkspaceSummary,
    },
    devices::{self, DeviceDirectory, Reach, Route, Selector},
    history::{HistoryMetadata, HistoryRecorder},
    playback::{
        ConcurrencyMode, Delivery, EngineVoice, Namespace, OutputTarget, PlaybackError,
        PlaybackHandle, PlaybackJob, PlaybackState, PreparedAudio, RodioAudio, SystemBackend,
        SystemTts, TtsAdapter, TtsCapabilities, stream::DeviceStreams,
    },
    provider::{UtterPipeTts, projected_utterance_options_schema, validate_utterance_options},
    store::{Principal, UserId, WorkspaceId, WorkspaceRefusal},
    web::McpCaller,
};

const TOOL_NAMES: [&str; 6] = [
    "cancel_playback",
    "get_audio_capabilities",
    "get_playback_status",
    "list_audio_cues",
    "play_audio_cue",
    "speak_text",
];

const SERVER_INSTRUCTIONS: &str = "Agent Speak creates audible, non-idempotent side effects. Use it only when the user asks for audible output or a startup-approved audio cue description clearly applies. Call get_audio_capabilities before the first playback action in a session, unless the user's default order will do: a playback call that gives neither `device` nor `tag` plays there, and fails with invalid_selector only when no default order is set (then call get_audio_capabilities). Call list_audio_cues before selecting an audio cue unless its catalog was already retrieved in this session. Omit gain and concurrency to use the user's configured defaults. To say where to play, give `device` or `tag`, not both, from what get_audio_capabilities lists (only devices that can play now are listed): one, or an ordered list. The first entry that can play now gets the item; with `reach: \"all\"`, every entry that can play gets it. `device` takes a device's `id` (stable) or its `name` (a display name the user may change; any case). If no entry can play, the call fails with each entry's reason (nothing_listening when any might play later) and nothing is queued. An accepted call lists the devices it plays on. Each device has its own queue: enqueue waits behind that device's active playback; interrupt stops what that device is playing, starts the replacement, and retains its queued items; mix starts alongside active items up to the advertised stream limit and otherwise waits in that device's FIFO. A tag plays one item on every listening device carrying it; it is playing once any device starts it, and terminal once every device is done. A successful playback call means accepted into the queue, not completed or audible. Use get_playback_status with its playback ID when terminal confirmation matters; completed means the audio was played out on at least one device, not that anyone heard it; do not repeat playback merely because completion is unconfirmed. Use cancel_playback only when the user asks to stop an accepted item or when stale playback must be stopped.";

#[derive(Debug, Error)]
pub enum ServerStartupError {
    #[error("audio cue '{cue_id}' failed decoder preflight: {source}")]
    AudioCuePreflight {
        cue_id: String,
        #[source]
        source: PlaybackError,
    },
    #[error("playback history could not be initialized: {0}")]
    History(#[source] std::io::Error),
    #[error(transparent)]
    Playback(#[from] PlaybackError),
}

enum ConfiguredTts {
    System(SystemTts),
    Utterpipe(UtterPipeTts),
}

impl TtsAdapter for ConfiguredTts {
    fn capabilities(&self) -> TtsCapabilities {
        match self {
            Self::System(tts) => tts.capabilities(),
            Self::Utterpipe(tts) => tts.capabilities(),
        }
    }

    fn speak(
        &mut self,
        text: String,
        gain: f32,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        match self {
            Self::System(tts) => tts.speak(text, gain, completion),
            Self::Utterpipe(tts) => tts.speak(text, gain, completion),
        }
    }

    fn speak_to(
        &mut self,
        text: String,
        gain: f32,
        target: &OutputTarget,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        match self {
            Self::System(tts) => tts.speak_to(text, gain, target, completion),
            Self::Utterpipe(tts) => tts.speak_to(text, gain, target, completion),
        }
    }

    fn speak_with_options_to(
        &mut self,
        text: String,
        utterance_options: serde_json::Map<String, serde_json::Value>,
        gain: f32,
        target: &OutputTarget,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        match self {
            Self::System(tts) => {
                tts.speak_with_options_to(text, utterance_options, gain, target, completion)
            }
            Self::Utterpipe(tts) => {
                tts.speak_with_options_to(text, utterance_options, gain, target, completion)
            }
        }
    }

    fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError> {
        match self {
            Self::System(tts) => tts.stop(playback_id),
            Self::Utterpipe(tts) => tts.stop(playback_id),
        }
    }

    fn finished(&mut self, playback_id: Uuid) {
        match self {
            Self::System(tts) => tts.finished(playback_id),
            Self::Utterpipe(tts) => tts.finished(playback_id),
        }
    }
}

/// The engine workspaces on "OS default" speak with.
#[derive(Clone, Debug)]
pub struct OsDefault {
    /// It's running and speech is on in the profile.
    pub available: bool,
    /// Its slug, when it is an UtterPipe engine.
    pub engine: Option<String>,
    /// "eSpeak NG", "System voice".
    pub name: String,
}

/// How long an installed engine may sit unused before it stops; the next
/// speech starts it again.
const ENGINE_IDLE: Duration = Duration::from_secs(10 * 60);

/// Everything that speaks: the profile file's engine, and the installed
/// engines workspaces chose, one process per distinct start configuration,
/// started when first needed.
struct Speech {
    profile: Option<ConfiguredTts>,
    /// The installed-engine slug the profile speaks with, if any.
    profile_engine: Option<String>,
    os_default_running: Arc<std::sync::atomic::AtomicBool>,
    /// Installed engines can run: web mode with a data directory.
    engines_allowed: bool,
    engines: HashMap<String, RunningEngine>,
    /// Which engine each started playback is on; `None`: the profile's.
    routes: HashMap<Uuid, Option<String>>,
    output: Option<RodioAudio>,
    maximum_characters: usize,
    maximum_audio_seconds: u64,
}

struct RunningEngine {
    tts: UtterPipeTts,
    voice: EngineVoice,
    last_used: Instant,
}

impl Speech {
    /// The running process for `voice`, started if need be.
    fn engine(&mut self, voice: &EngineVoice) -> Result<&mut UtterPipeTts, PlaybackError> {
        let key = voice.process_key();
        if !self.engines.contains_key(&key) {
            if !self.engines_allowed {
                return Err(PlaybackError::Backend(
                    "installed engines are unavailable here".into(),
                ));
            }
            let output = self
                .output
                .as_ref()
                .ok_or_else(|| PlaybackError::Backend("audio output is unavailable".into()))?;
            let config = crate::config::TtsConfig {
                enabled: true,
                provider: TtsProvider::Utterpipe(crate::config::UtterPipeTtsConfig {
                    provider: voice.engine.clone(),
                    audio_deliveries: Vec::new(),
                    provider_environment: Vec::new(),
                    provider_options: voice.provider_options.clone(),
                    utterance_options: voice.utterance_options.clone(),
                    agent_utterance_options: Vec::new(),
                }),
                // Each workspace checks its own longest text.
                maximum_characters: self.maximum_characters.max(WORKSPACE_TEXT_CEILING as usize),
            };
            // Settings › Server › Longest sound, as when this engine starts.
            let tts = UtterPipeTts::new_with_audio(
                config,
                crate::web::settings::server()
                    .longest_sound_seconds
                    .unwrap_or(self.maximum_audio_seconds),
                output.shared_client(),
            )?;
            self.engines.insert(
                key.clone(),
                RunningEngine {
                    tts,
                    voice: voice.clone(),
                    last_used: Instant::now(),
                },
            );
        }
        let running = self.engines.get_mut(&key).expect("just started");
        running.last_used = Instant::now();
        Ok(&mut running.tts)
    }

    /// Stop engines nothing has used for [`ENGINE_IDLE`].
    fn stop_idle(&mut self) {
        let busy: HashSet<&String> = self.routes.values().flatten().collect();
        let idle: Vec<String> = self
            .engines
            .iter()
            .filter(|(key, running)| {
                !busy.contains(key) && running.last_used.elapsed() >= ENGINE_IDLE
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in idle {
            self.engines.remove(&key);
        }
    }

    fn profile(&mut self) -> Result<&mut ConfiguredTts, PlaybackError> {
        self.profile
            .as_mut()
            .ok_or_else(|| PlaybackError::Backend("speech is off in the profile file".into()))
    }

    fn routed(&mut self, playback_id: Uuid) -> Result<&mut dyn TtsAdapter, PlaybackError> {
        match self.routes.get(&playback_id).cloned().flatten() {
            Some(key) => self
                .engines
                .get_mut(&key)
                .map(|running| &mut running.tts as &mut dyn TtsAdapter)
                .ok_or_else(|| PlaybackError::Backend("the engine has stopped".into())),
            None => Ok(self.profile()? as &mut dyn TtsAdapter),
        }
    }
}

impl TtsAdapter for Speech {
    fn capabilities(&self) -> TtsCapabilities {
        match &self.profile {
            Some(tts) => tts.capabilities(),
            None => TtsCapabilities {
                voice_id: None,
                completion_observable: true,
                stoppable: true,
                volume_controllable: true,
            },
        }
    }

    fn speak(
        &mut self,
        text: String,
        gain: f32,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        let playback_id = completion.playback_id();
        self.profile()?.speak(text, gain, completion)?;
        self.routes.insert(playback_id, None);
        Ok(())
    }

    fn speak_to(
        &mut self,
        text: String,
        gain: f32,
        target: &OutputTarget,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        let playback_id = completion.playback_id();
        self.profile()?.speak_to(text, gain, target, completion)?;
        self.routes.insert(playback_id, None);
        Ok(())
    }

    fn speak_with_options_to(
        &mut self,
        text: String,
        utterance_options: serde_json::Map<String, serde_json::Value>,
        gain: f32,
        target: &OutputTarget,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        let playback_id = completion.playback_id();
        self.profile()?
            .speak_with_options_to(text, utterance_options, gain, target, completion)?;
        self.routes.insert(playback_id, None);
        Ok(())
    }

    fn speak_with_voice_to(
        &mut self,
        text: String,
        utterance_options: serde_json::Map<String, serde_json::Value>,
        voice: Option<&EngineVoice>,
        gain: f32,
        target: &OutputTarget,
        completion: crate::playback::CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        self.stop_idle();
        let Some(voice) = voice else {
            return self.speak_with_options_to(text, utterance_options, gain, target, completion);
        };
        let playback_id = completion.playback_id();
        self.engine(voice)?.speak_with_options_to(
            text,
            utterance_options,
            gain,
            target,
            completion,
        )?;
        self.routes.insert(playback_id, Some(voice.process_key()));
        Ok(())
    }

    fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError> {
        self.routed(playback_id)?.stop(playback_id)
    }

    fn stop_engine(&mut self, engine: &str, voice: Option<&str>) {
        self.engines.retain(|_, running| {
            let started_with = running.voice.provider_options.get("voice");
            !(running.voice.engine == engine
                && voice.is_none_or(|voice| started_with.and_then(|v| v.as_str()) == Some(voice)))
        });
        // Removing the profile's engine leaves OS default unavailable.
        if voice.is_none()
            && self.profile_engine.as_deref() == Some(engine)
            && self.profile.is_some()
        {
            self.profile = None;
            self.os_default_running
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn finished(&mut self, playback_id: Uuid) {
        if let Ok(tts) = self.routed(playback_id) {
            tts.finished(playback_id);
        }
        self.routes.remove(&playback_id);
        self.stop_idle();
    }
}

/// Who is calling: from the web guards' identity on an HTTP request, else a
/// local caller (stdio, the desktop transport).
#[derive(Clone, Debug)]
struct Caller {
    namespace: Namespace,
    workspace: Option<(UserId, WorkspaceId)>,
    /// Who to credit in activity and history.
    agent: AgentRef,
    /// A web caller whose workspace each call resolves;
    /// `None` for local callers.
    web: Option<McpCaller>,
}

impl Caller {
    const LOCAL: Self = Self {
        namespace: Namespace::Local,
        workspace: None,
        agent: AgentRef::Client(None),
        web: None,
    };

    /// rmcp copies the HTTP request's parts, with the identity the web
    /// guards attached, into each tool call's context.
    fn of(context: &RequestContext<RoleServer>) -> Self {
        let client = context
            .peer
            .peer_info()
            .map(|info| Arc::<str>::from(info.client_info.name.as_str()));
        let mut caller = Self::from_parts(context.extensions.get::<axum::http::request::Parts>());
        if let AgentRef::Client(name) = &mut caller.agent {
            *name = client;
        }
        caller
    }

    fn from_parts(parts: Option<&axum::http::request::Parts>) -> Self {
        let Some(identity) = parts
            .and_then(|parts| parts.extensions.get::<McpCaller>())
            .cloned()
        else {
            return Self::LOCAL;
        };
        let agent = match identity.principal {
            Principal::Agent(agent) => AgentRef::Token(agent.token_id),
            Principal::Guest => AgentRef::Client(None),
        };
        Self {
            // Unresolved: no namespace or workspace reaches anything yet.
            namespace: Namespace::Workspace(0),
            workspace: None,
            agent,
            web: Some(identity),
        }
    }
}

fn workspace_failure(refusal: WorkspaceRefusal) -> ToolFailure {
    ToolFailure::new(refusal.code(), refusal.to_string(), false)
}

#[derive(Clone)]
pub struct AgentSpeakServer {
    profile: Arc<ProfileConfig>,
    capabilities: Arc<EffectiveCapabilities>,
    playback: PlaybackHandle,
    history: Option<HistoryRecorder>,
    activity: Activity,
    utterance_options_schema: Arc<Option<serde_json::Value>>,
    directory: DeviceDirectory,
    streams: DeviceStreams,
    /// The profile's engine (OS default) is running; false once it was
    /// stopped for removal.
    os_default_running: Arc<std::sync::atomic::AtomicBool>,
    /// Local callers' tools: the profile's.
    tool_router: ToolRouter<Self>,
    /// Web callers' tools, each workspace seeing those its settings allow.
    web_router: ToolRouter<Self>,
    /// Connected MCP sessions, told when their tool list changes.
    peers: Arc<std::sync::Mutex<Vec<rmcp::service::Peer<RoleServer>>>>,
    /// Uploaded sounds; set in web mode.
    audio_dir: Arc<std::sync::OnceLock<std::path::PathBuf>>,
}

/// Sound files play when the profile has sound cues, or with the web page
/// (`web`), whose soundboards hold uploaded sounds.
fn plays_sound_files(profile: &crate::config::ProfileConfig, web: bool) -> bool {
    web || profile
        .audio_cues
        .iter()
        .any(|cue| cue.kind == AudioCueKind::AudioFile)
}

/// The longest text a workspace may allow; its engines accept this much.
pub const WORKSPACE_TEXT_CEILING: u32 = 5000;

impl AgentSpeakServer {
    /// Preflight configured media, initialize only the required native
    /// backends, and freeze the policy-shaped MCP surface.
    pub fn new(config: ValidatedConfig) -> Result<Self, ServerStartupError> {
        preflight_config_media(config.profile())?;

        let profile = config.profile();
        let audio_enabled = plays_sound_files(profile, crate::engines::installed().is_some());
        let tts_enabled = (profile.permissions.arbitrary_text && profile.tts.enabled)
            || profile
                .audio_cues
                .iter()
                .any(|cue| cue.kind == AudioCueKind::Speech);
        // Workspaces may speak with installed engines (web mode).
        let engines_allowed =
            profile.permissions.arbitrary_text && crate::engines::installed().is_some();
        let maximum_characters = profile.tts.maximum_characters;
        let os_default_running = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let os_default_flag = os_default_running.clone();
        let profile_engine = profile
            .tts
            .utterpipe()
            .map(|provider| provider.provider.clone());
        let tts_config = profile.tts.clone();
        let maximum_audio_seconds = profile.playback.maximum_audio_seconds;
        let maximum_queue_items = profile.playback.maximum_queue_items;
        let maximum_mix_streams = profile.playback.maximum_mix_streams;
        let streams = DeviceStreams::default();
        let actor_streams = streams.clone();
        let (playback, utterance_options_schema) =
            PlaybackHandle::spawn_with_metadata_and_active_capacity(
                maximum_queue_items,
                maximum_mix_streams,
                move || {
                    let output = (audio_enabled || tts_enabled || engines_allowed)
                        .then(|| RodioAudio::with_streams(actor_streams))
                        .transpose()?;
                    let audio = audio_enabled.then(|| {
                        output
                            .as_ref()
                            .expect("enabled output service")
                            .shared_client()
                    });
                    let (profile_tts, utterance_options_schema) = if tts_enabled {
                        let started = (|| -> Result<_, PlaybackError> {
                            Ok(match &tts_config.provider {
                                TtsProvider::System(system) => (
                                    ConfiguredTts::System(SystemTts::new_with_audio(
                                        (!system.voice_id.is_empty())
                                            .then_some(system.voice_id.as_str()),
                                        output
                                            .as_ref()
                                            .expect("enabled output service")
                                            .shared_client(),
                                    )?),
                                    None,
                                ),
                                TtsProvider::Utterpipe(provider) => {
                                    let allowed = provider.agent_utterance_options.clone();
                                    let tts = UtterPipeTts::new_with_audio(
                                        tts_config.clone(),
                                        maximum_audio_seconds,
                                        output
                                            .as_ref()
                                            .expect("enabled output service")
                                            .shared_client(),
                                    )?;
                                    let schema = projected_utterance_options_schema(
                                        tts.initialization(),
                                        &allowed,
                                    )
                                    .map_err(|error| PlaybackError::Backend(error.to_string()))?;
                                    (ConfiguredTts::Utterpipe(tts), Some(schema))
                                }
                            })
                        })();
                        match started {
                            Ok((tts, schema)) => (Some(tts), schema),
                            // In web mode an engine removed in Settings leaves
                            // OS default unavailable, not the server down.
                            Err(error) if engines_allowed => {
                                // Before any engine is installed, say what
                                // to do on the web page, not about the PATH.
                                let missing = profile_engine.as_deref().is_some_and(|slug| {
                                    crate::provider::discover_provider(slug).is_err()
                                });
                                if missing {
                                    // A startup fact, like the others `serve` prints.
                                    eprintln!(
                                        "speech engines: none installed yet; install one in Settings › Engines"
                                    );
                                } else {
                                    tracing::warn!(%error, "the profile's speech engine can't start");
                                }
                                (None, None)
                            }
                            Err(error) => return Err(error),
                        }
                    } else {
                        (None, None)
                    };
                    os_default_flag
                        .store(profile_tts.is_some(), std::sync::atomic::Ordering::SeqCst);
                    let tts = (profile_tts.is_some() || engines_allowed).then(|| Speech {
                        profile: profile_tts,
                        profile_engine,
                        os_default_running: os_default_flag,
                        engines_allowed,
                        engines: HashMap::new(),
                        routes: HashMap::new(),
                        output: output.as_ref().map(RodioAudio::shared_client),
                        maximum_characters,
                        maximum_audio_seconds,
                    });
                    Ok((SystemBackend::new(audio, tts), utterance_options_schema))
                },
            )?;

        let history = if profile.logging.history_enabled {
            let path = profile.logging.history_path.as_deref().ok_or_else(|| {
                ServerStartupError::History(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "history path is missing",
                ))
            })?;
            Some(
                HistoryRecorder::start(path, playback.subscribe())
                    .map_err(ServerStartupError::History)?,
            )
        } else {
            None
        };

        let mut server = Self::from_parts(config, playback, utterance_options_schema, streams);
        server.history = history;
        server.os_default_running = os_default_running;
        Ok(server)
    }

    #[cfg(not(test))]
    fn directory(config: &ValidatedConfig, streams: &DeviceStreams) -> DeviceDirectory {
        DeviceDirectory::new(&config.profile().outputs, streams.clone())
    }

    /// Tests: one stand-in output, `test:speakers`, the OS default.
    #[cfg(test)]
    fn directory(config: &ValidatedConfig, streams: &DeviceStreams) -> DeviceDirectory {
        DeviceDirectory::with_discovery(&config.profile().outputs, streams.clone(), || {
            vec![crate::playback::OutputDevice {
                device_id: "test:speakers".into(),
                // Named so the built-in profile's automatic pick is `system`.
                name: "System".into(),
                is_default: true,
            }]
        })
    }

    fn from_parts(
        config: ValidatedConfig,
        playback: PlaybackHandle,
        utterance_options_schema: Option<serde_json::Value>,
        streams: DeviceStreams,
    ) -> Self {
        let with_schema = |mut router: ToolRouter<Self>| {
            if let Some(route) = router.map.get_mut("speak_text") {
                let input_schema = Arc::make_mut(&mut route.attr.input_schema);
                let properties = input_schema
                    .get_mut("properties")
                    .and_then(serde_json::Value::as_object_mut)
                    .expect("generated speak_text schema has object properties");
                match utterance_options_schema.as_ref() {
                    Some(schema) => {
                        properties.insert("utterance_options".into(), schema.clone());
                    }
                    None => {
                        properties.remove("utterance_options");
                    }
                }
            }
            router
        };
        let mut tool_router = Self::tool_router();
        for name in TOOL_NAMES {
            if !config.capabilities().tools.iter().any(|tool| tool == name) {
                tool_router.remove_route(name);
            }
        }
        let tool_router = with_schema(tool_router);
        // Speaking any text still needs the profile's permission.
        let mut web_router = Self::tool_router();
        if !config.profile().permissions.arbitrary_text {
            web_router.remove_route("speak_text");
        }
        let web_router = with_schema(web_router);

        let activity = Activity::default();
        activity.follow(playback.subscribe());
        Self {
            profile: Arc::new(config.profile().clone()),
            capabilities: Arc::new(config.capabilities().clone()),
            playback,
            history: None,
            os_default_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            activity,
            utterance_options_schema: Arc::new(utterance_options_schema),
            directory: Self::directory(&config, &streams),
            streams,
            tool_router,
            web_router,
            peers: Arc::default(),
            audio_dir: Arc::default(),
        }
    }

    /// Where soundboard sounds are kept (web mode).
    pub fn set_audio_dir(&self, path: std::path::PathBuf) {
        let _ = self.audio_dir.set(path);
    }

    pub fn audio_dir(&self) -> Option<&std::path::Path> {
        self.audio_dir.get().map(std::path::PathBuf::as_path)
    }

    /// Speak `text` in the workspace's voice for the page that asked (a
    /// Sounds preview), not on any device: a 16-bit mono WAV. Nothing is
    /// recorded in history.
    pub async fn preview_phrase(
        &self,
        text: String,
        workspace: (UserId, WorkspaceId),
    ) -> Result<Vec<u8>, String> {
        let caller = Caller {
            agent: AgentRef::Client(Some(Arc::from("Web UI"))),
            namespace: Namespace::Workspace(workspace.1.get()),
            workspace: Some(workspace),
            ..Caller::LOCAL
        };
        let voice = self
            .workspace_voice(&caller)
            .await
            .map_err(|_| "This workspace's voice isn't available.".to_owned())?;
        if voice.is_none() && !self.profile.tts.enabled {
            return Err("The default workspace has no voice.".to_owned());
        }
        let playback_id = Uuid::new_v4();
        // Any number no device uses: device IDs are positive.
        let capture = -i64::from(playback_id.as_fields().0 & 0x7fff_ffff) - 1;
        self.streams
            .start_capture(capture)
            .map_err(|error| error.to_string())?;
        let target = OutputTarget::Capture(capture);
        let job = match voice {
            Some(voice) => PlaybackJob::speech_with_voice_to(playback_id, text, voice, 1.0, target),
            None => PlaybackJob::speech_to(playback_id, text, 1.0, target),
        };
        let submitted = self
            .playback
            .submit_to(
                playback_id,
                caller.namespace,
                vec![crate::playback::Delivery {
                    lane: format!("preview:{capture}"),
                    job,
                }],
                ConcurrencyMode::Enqueue,
            )
            .await;
        let mut events = self.playback.subscribe();
        let outcome = match submitted {
            Err(error) => Err(error.to_string()),
            Ok(_) => {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(130);
                loop {
                    if let Ok(Some(status)) = self.playback.status(playback_id).await
                        && status.state.is_terminal()
                    {
                        break match status.state {
                            crate::playback::PlaybackState::Completed => Ok(()),
                            _ => Err("The voice couldn't speak it.".to_owned()),
                        };
                    }
                    let wait = tokio::time::timeout_at(
                        deadline.min(tokio::time::Instant::now() + Duration::from_millis(200)),
                        events.recv(),
                    );
                    if wait.await.is_err() && tokio::time::Instant::now() >= deadline {
                        let _ = self.playback.cancel(playback_id).await;
                        break Err("Speaking it took too long.".to_owned());
                    }
                }
            }
        };
        let samples = self.streams.finish_capture(capture);
        outcome?;
        Ok(crate::playback::stream::pcm_wav(
            &samples,
            crate::playback::stream::CAPTURE_SAMPLE_RATE,
        ))
    }

    /// Tell every connected agent its tool list may have changed: a
    /// workspace's settings or soundboards changed. Agents list
    /// again; one whose list didn't change loses nothing.
    pub async fn notify_tools_changed(&self) {
        let peers = self
            .peers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let mut gone = Vec::new();
        for (index, peer) in peers.iter().enumerate() {
            if peer.is_transport_closed() || peer.notify_tool_list_changed().await.is_err() {
                gone.push(index);
            }
        }
        if !gone.is_empty() {
            let mut kept = self
                .peers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            kept.retain(|peer| !peer.is_transport_closed());
        }
    }

    /// The tools this caller sees: the profile's for a local caller; for a
    /// web caller, those its workspace allows.
    async fn tools_for(&self, caller: Caller) -> Vec<rmcp::model::Tool> {
        if caller.web.is_none() {
            return self.tool_router.list_all();
        }
        let all = self.web_router.list_all();
        // An agent that must name a workspace sees every tool; each call
        // is still checked against the workspace it names.
        let Ok(caller) = self.settle(caller, None).await else {
            return all;
        };
        let Ok(Some((policy, items))) = self.workspace_rules(&caller).await else {
            return all;
        };
        all.into_iter()
            .filter(|tool| match tool.name.as_ref() {
                "speak_text" => policy.allow_text,
                "list_audio_cues" | "play_audio_cue" => !items.is_empty(),
                _ => true,
            })
            .collect()
    }

    /// A web caller's workspace settings and the soundboard items it may
    /// play; `None` for a local caller.
    /// Where a call that names no device or tag plays: the workspace's
    /// default order, or the profile's for a local caller.
    async fn default_order(&self, caller: &Caller) -> Result<Vec<Selector>, ToolFailure> {
        if caller.workspace.is_none() {
            return Ok(self.profile.outputs.default_order.clone());
        }
        Ok(self
            .workspace_rules(caller)
            .await?
            .map(|(policy, _)| policy.default_order)
            .unwrap_or_default())
    }

    async fn workspace_rules(
        &self,
        caller: &Caller,
    ) -> Result<Option<(crate::store::WorkspacePolicy, Vec<crate::store::SoundItem>)>, ToolFailure>
    {
        let (Some((_, workspace)), Some(store)) = (caller.workspace, self.directory.store()) else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            Ok::<_, crate::store::StoreError>((
                store.workspace_policy(workspace)?,
                store.workspace_items(workspace)?,
            ))
        })
        .await
        .ok()
        .and_then(Result::ok)
        .map(Some)
        .ok_or_else(|| {
            ToolFailure::new(
                "playback_unavailable",
                "the server's store is unavailable",
                true,
            )
        })
    }

    /// The volume an agent in this workspace gets when it sets none.
    pub fn default_gain_in(&self, policy: &crate::store::WorkspacePolicy) -> f64 {
        workspace_default_gain(Some(policy), &self.profile.playback)
    }

    /// The server's queue length and sounds at once: each device's ceiling.
    pub fn profile_queue_limits(&self) -> (usize, usize) {
        (
            self.profile.playback.maximum_queue_items,
            self.profile.playback.maximum_mix_streams,
        )
    }

    /// The profile's audio cues, imported once into a soundboard.
    pub fn profile_audio_cues(&self) -> &[crate::config::AudioCueConfig] {
        &self.profile.audio_cues
    }

    /// The profile's longest text, a workspace's default.
    pub fn profile_maximum_characters(&self) -> usize {
        self.profile.tts.maximum_characters
    }

    /// The profile's lowest, highest and default gain, a workspace's
    /// defaults.
    pub fn profile_gains(&self) -> (f64, f64, f64) {
        let playback = &self.profile.playback;
        (
            playback.minimum_gain,
            playback.maximum_gain,
            playback.default_gain,
        )
    }

    /// The profile's longest sound, for Settings › Server's default.
    pub fn profile_maximum_audio_seconds(&self) -> u64 {
        self.profile.playback.maximum_audio_seconds
    }

    /// Home's test sentence, credited to the web UI. Returns how many
    /// devices it went to.
    /// Returns the IDs of the devices it plays on.
    pub async fn speak_from_web(
        &self,
        text: &str,
        workspace: Option<(UserId, WorkspaceId)>,
    ) -> Vec<String> {
        let mut caller = Caller {
            agent: AgentRef::Client(Some(Arc::from("Web UI"))),
            ..Caller::LOCAL
        };
        // A workspace's Play test: its devices, with its voice.
        if let Some((user, id)) = workspace {
            caller.namespace = Namespace::Workspace(id.get());
            caller.workspace = Some((user, id));
        }
        // Home's test: one sentence on every device that can play now.
        let (devices, allowed) = self.directory.snapshot(caller.workspace).await;
        let names: Vec<String> = devices
            .iter()
            .filter(|device| device.listening && allowed.permits(device))
            .map(|device| device.name.clone())
            .collect();
        for name in &names {
            let Ok(input) = serde_json::from_value::<SpeakTextInput>(
                serde_json::json!({ "text": text, "device": name }),
            ) else {
                continue;
            };
            let _ = self.speak_text_as(caller.clone(), Parameters(input)).await;
        }
        if names.is_empty() {
            // Shown on Home as not played, like an agent's call would be.
            let now = OffsetDateTime::now_utc().unix_timestamp();
            self.activity.record(ActivityItem {
                id: Uuid::new_v4(),
                namespace: caller.namespace,
                agent: caller.agent.clone(),
                kind: ActivityKind::Speech,
                text: self.activity.keep_text().then(|| text.to_owned()),
                devices: Vec::new(),
                tag: None,
                state: PlaybackState::Failed,
                error: Some("nothing listening".into()),
                created_at: now,
                ended_at: Some(now),
            });
        }
        names
    }

    /// Workspaces' "OS default" choice: what the profile (or the built-in
    /// default) speaks with, and whether it can now.
    pub fn os_default(&self) -> OsDefault {
        let running = self
            .os_default_running
            .load(std::sync::atomic::Ordering::SeqCst);
        let (engine, name) = match &self.profile.tts.provider {
            TtsProvider::System(_) => (None, "System voice".to_owned()),
            TtsProvider::Utterpipe(provider) => (
                Some(provider.provider.clone()),
                crate::engines::release(&provider.provider).map_or_else(
                    || provider.provider.clone(),
                    |release| release.name.to_owned(),
                ),
            ),
        };
        OsDefault {
            available: running && self.profile.tts.enabled,
            engine,
            name,
        }
    }

    /// Stop an installed engine's processes (only `voice`'s, if given)
    /// before it is removed.
    pub async fn stop_engine(&self, engine: &str, voice: Option<&str>) {
        if let Err(error) = self.playback.stop_engine(engine, voice).await {
            tracing::warn!(%error, engine, "couldn't stop the engine");
        }
    }

    /// The UtterPipe engine the profile uses, if any.
    pub fn engine_in_use(&self) -> Option<&str> {
        match &self.profile.tts.provider {
            TtsProvider::Utterpipe(provider) if self.profile.tts.enabled => {
                Some(provider.provider.as_str())
            }
            _ => None,
        }
    }

    /// Recent playback, for the web UI.
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// The playback actor, for the web UI's skip and stop.
    pub fn playback(&self) -> &PlaybackHandle {
        &self.playback
    }

    /// Browser devices' audio streams; the WebRTC transport subscribes here.
    pub fn device_streams(&self) -> &DeviceStreams {
        &self.streams
    }

    /// The devices agents address; web mode attaches the store to it.
    pub fn devices(&self) -> &DeviceDirectory {
        &self.directory
    }

    pub async fn shutdown(&self) -> Result<(), PlaybackError> {
        let result = self.playback.shutdown().await;
        if let Some(history) = &self.history {
            history.shutdown().await;
        }
        result
    }

    /// Visible tool names, primarily useful for startup diagnostics and
    /// contract tests. This never includes policy-disabled routes.
    pub fn registered_tool_names(&self) -> Vec<String> {
        self.tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.into_owned())
            .collect()
    }

    /// Actor handle used by the optional local human-control channel.
    pub fn playback_handle(&self) -> PlaybackHandle {
        self.playback.clone()
    }

    fn resolve_playback_options(
        &self,
        gain: Option<f64>,
        concurrency: Option<PolicyConcurrency>,
        default_gain: f64,
    ) -> Result<(f64, ConcurrencyMode), ToolFailure> {
        self.resolve_playback_options_in(gain, concurrency, default_gain, None)
    }

    /// As above, within a workspace's allowed volume range when it set one.
    fn resolve_playback_options_in(
        &self,
        gain: Option<f64>,
        concurrency: Option<PolicyConcurrency>,
        default_gain: f64,
        workspace: Option<&crate::store::WorkspacePolicy>,
    ) -> Result<(f64, ConcurrencyMode), ToolFailure> {
        let gain = gain.unwrap_or(default_gain);
        let policy = &self.profile.playback;
        let minimum = workspace
            .and_then(|workspace| workspace.minimum_gain)
            .unwrap_or(policy.minimum_gain);
        let maximum = workspace
            .and_then(|workspace| workspace.maximum_gain)
            .unwrap_or(policy.maximum_gain);
        if !gain.is_finite() || gain < minimum || gain > maximum {
            return Err(ToolFailure::new(
                "invalid_gain",
                format!("gain must be between {minimum:.2} and {maximum:.2}"),
                false,
            ));
        }

        let concurrency = concurrency.unwrap_or(policy.default_concurrency);
        if !policy.allowed_concurrency.contains(&concurrency) {
            return Err(ToolFailure::new(
                "concurrency_not_allowed",
                "the requested concurrency mode is not allowed by startup policy",
                false,
            ));
        }

        Ok((
            gain,
            match concurrency {
                PolicyConcurrency::Enqueue => ConcurrencyMode::Enqueue,
                PolicyConcurrency::Interrupt => ConcurrencyMode::Interrupt,
                PolicyConcurrency::Mix => ConcurrencyMode::Mix,
            },
        ))
    }

    /// The devices a call goes to, by the agent's `device` or `tag`:
    /// each one's name, for history, and its route.
    ///
    /// Also returns the tag asked for, if any, for the activity view. A
    /// call that finds nothing listening is shown there as not played.
    async fn resolve_devices(
        &self,
        caller: &Caller,
        device: Option<Names>,
        tag: Option<Names>,
        reach: Option<Reach>,
        kind: ActivityKind,
        live_text: Option<&str>,
    ) -> Result<(Vec<(String, OutputTarget)>, Option<String>), ToolFailure> {
        let invalid = |error: devices::SelectorError| {
            ToolFailure::new("invalid_selector", error.to_string(), false)
        };
        let named = Selector::from_arguments(device.map(Names::into_vec), tag.map(Names::into_vec))
            .map_err(invalid)?;
        let explicit = named.is_some();
        let entries = match named {
            Some(entries) => entries,
            None => self.default_order(caller).await?,
        };
        let (devices, allowed) = self.directory.snapshot(caller.workspace).await;
        // A workspace's order holds all its devices, the saved entries first.
        let entries = if caller.workspace.is_some() && !explicit {
            devices::whole_order(entries, &devices, &allowed)
        } else {
            entries
        };
        if entries.is_empty() {
            return Err(invalid(devices::SelectorError::Neither));
        }
        let found = devices::resolve_list(&devices, &allowed, &entries, reach.unwrap_or_default());
        // The tags it played by, for the activity view.
        let tag = match &found {
            Ok((_, used)) => {
                let tags: Vec<String> = used
                    .iter()
                    .filter_map(|entry| match entry {
                        Selector::Tag(tag) => {
                            Some(tag.chars().filter(|c| !c.is_control()).take(64).collect())
                        }
                        Selector::Device(_) => None,
                    })
                    .collect();
                (!tags.is_empty()).then(|| tags.join(", "))
            }
            Err(_) => None,
        };
        let found = match found {
            Ok((found, _)) => found,
            Err(error) => {
                // Nothing listening may change any moment; an unknown name won't.
                let retryable = error.code() == "nothing_listening";
                if retryable {
                    let now = OffsetDateTime::now_utc().unix_timestamp();
                    self.activity.record(ActivityItem {
                        id: Uuid::new_v4(),
                        namespace: caller.namespace,
                        agent: caller.agent.clone(),
                        kind,
                        text: live_text
                            .filter(|_| kind != ActivityKind::Speech || self.activity.keep_text())
                            .map(str::to_owned),
                        devices: Vec::new(),
                        tag: None,
                        state: PlaybackState::Failed,
                        error: Some("nothing listening".into()),
                        created_at: now,
                        ended_at: Some(now),
                    });
                }
                return Err(ToolFailure::new(error.code(), error.to_string(), retryable));
            }
        };
        let targets = found
            .into_iter()
            .map(|device| match &device.route {
                Route::Server(target) => (device.name.clone(), target.clone()),
                Route::Browser(id) => (device.name.clone(), OutputTarget::Browser(*id)),
            })
            .collect();
        Ok((targets, tag))
    }

    #[cfg(test)]
    async fn resolve_targets(
        &self,
        device: Option<String>,
        tag: Option<String>,
    ) -> Result<Vec<(String, OutputTarget)>, ToolFailure> {
        self.resolve_devices(
            &Caller::LOCAL,
            device.map(Names::One),
            tag.map(Names::One),
            None,
            ActivityKind::Speech,
            None,
        )
        .await
        .map(|(targets, _)| targets)
    }

    /// Queue one item: one job per device, seen by the agent as one item.
    /// `live_text` is what the activity view shows while the item is live:
    /// the spoken text, or the cue's ID.
    #[allow(clippy::too_many_arguments)]
    async fn accept(
        &self,
        caller: &Caller,
        playback_id: Uuid,
        jobs: Vec<(String, PlaybackJob)>,
        mode: ConcurrencyMode,
        history_metadata: HistoryMetadata,
        live_text: Option<String>,
        tag: Option<String>,
    ) -> Result<AcceptanceOutput, ToolFailure> {
        // Each device's master volume scales what plays there.
        let jobs: Vec<(String, PlaybackJob)> = jobs
            .into_iter()
            .map(|(lane, mut job)| {
                if let Some(limits) = crate::playback::device_limits(&lane) {
                    job.gain *= limits.master_volume;
                }
                (lane, job)
            })
            .collect();
        self.activity.record(ActivityItem {
            id: playback_id,
            namespace: caller.namespace,
            agent: caller.agent.clone(),
            kind: match history_metadata.tool {
                "speak_text" => ActivityKind::Speech,
                "play_audio_cue" => ActivityKind::Cue,
                _ => ActivityKind::Audio,
            },
            text: live_text,
            devices: jobs.iter().map(|(lane, _)| lane.clone()).collect(),
            tag,
            state: PlaybackState::Accepted,
            error: None,
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            ended_at: None,
        });
        if let Some(history) = &self.history {
            history.track(playback_id, history_metadata);
        }
        let lanes: Vec<String> = jobs.iter().map(|(lane, _)| lane.clone()).collect();
        let deliveries = jobs
            .into_iter()
            .map(|(lane, job)| Delivery { lane, job })
            .collect();

        match self
            .playback
            .submit_to(playback_id, caller.namespace, deliveries, mode)
            .await
        {
            Ok(accepted) => Ok(AcceptanceOutput {
                playback_id: accepted.playback_id.to_string(),
                status: "accepted",
                devices: lanes,
                accepted_at: OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_else(|_| "unknown".to_owned()),
            }),
            Err(error) => {
                self.activity.forget(playback_id);
                if let Some(history) = &self.history {
                    history.forget(playback_id);
                }
                Err(ToolFailure::from_playback(error))
            }
        }
    }

    fn prepare_audio(&self, path: &Path) -> Result<PreparedAudio, ToolFailure> {
        prepare_audio_path(path, duration_limit(&self.profile)).map_err(ToolFailure::from_playback)
    }

    fn result<T: Serialize>(value: &T) -> CallToolResult {
        match serde_json::to_value(value) {
            Ok(value) => CallToolResult::structured(value),
            Err(_) => ToolFailure::new(
                "request_not_accepted",
                "the result could not be serialized",
                true,
            )
            .into_result(),
        }
    }
}

#[tool_router]
impl AgentSpeakServer {
    #[tool(
        name = "get_audio_capabilities",
        description = "Call this once before the first audible action in a session. Returns the startup policy, visible tools, the devices you may address that can play now (ID, display name and tags), defaults, and limits without playing audio. Device availability changes; call again rather than relying on an old answer.",
        annotations(title = "Get Audio Capabilities", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false),
        output_schema = rmcp::handler::server::tool::schema_for_type::<EffectiveCapabilities>()
    )]
    async fn get_audio_capabilities(
        &self,
        Parameters(input): Parameters<WorkspaceInput>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.get_audio_capabilities_as(Caller::of(&context), Parameters(input))
            .await
    }

    #[tool(
        name = "cancel_playback",
        description = "Stop active playback or remove a queued item by an ID previously accepted by this server. Cancelling an already-terminal item is an idempotent no-op. This affects audible output and should be used only when the user asks to stop an item or stale playback must be stopped.",
        annotations(title = "Cancel Playback", read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false),
        output_schema = rmcp::handler::server::tool::schema_for_type::<CancellationOutput>()
    )]
    async fn cancel_playback(
        &self,
        Parameters(input): Parameters<PlaybackIdInput>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.cancel_playback_as(Caller::of(&context), Parameters(input))
            .await
    }

    #[tool(
        name = "get_playback_status",
        description = "Return the current or retained terminal lifecycle state for a playback ID previously accepted by this server. This does not play audio and never returns spoken text, cue text, or source paths. Recent terminal results are retained only up to the advertised item limit.",
        annotations(title = "Get Playback Status", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false),
        output_schema = rmcp::handler::server::tool::schema_for_type::<PlaybackStatusOutput>()
    )]
    async fn get_playback_status(
        &self,
        Parameters(input): Parameters<PlaybackIdInput>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.get_playback_status_as(Caller::of(&context), Parameters(input))
            .await
    }

    #[tool(
        name = "list_audio_cues",
        description = "Call before choosing an audio cue unless this session already retrieved the catalog. Returns startup-approved audio cue IDs and descriptions explaining when they apply; does not play audio or reveal source paths or speech text.",
        annotations(title = "List Audio Cues", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false),
        output_schema = rmcp::handler::server::tool::schema_for_type::<AudioCueListOutput>()
    )]
    async fn list_audio_cues(
        &self,
        Parameters(input): Parameters<WorkspaceInput>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        // A web agent: its workspace's soundboards.
        if Caller::of(&context).web.is_some() {
            let caller = match self.settle(Caller::of(&context), input.workspace).await {
                Ok(caller) => caller,
                Err(failure) => return failure.into_result(),
            };
            let (policy, items) = match self.workspace_rules(&caller).await {
                Ok(Some(rules)) => rules,
                Ok(None) => (Default::default(), Vec::new()),
                Err(failure) => return failure.into_result(),
            };
            if items.is_empty() {
                return ToolFailure::new(
                    "permission_denied",
                    "this workspace has no soundboard to play from",
                    false,
                )
                .into_result();
            }
            let default_gain = workspace_default_gain(Some(&policy), &self.profile.playback);
            return Self::result(&AudioCueListOutput {
                audio_cues: items
                    .into_iter()
                    .map(|item| crate::config::AudioCueSummary {
                        kind: match item.kind {
                            crate::store::SoundKind::Phrase(_) => AudioCueKind::Speech,
                            crate::store::SoundKind::Sound { .. } => AudioCueKind::AudioFile,
                        },
                        id: item.slug,
                        description: Some(item.name),
                        default_gain,
                    })
                    .collect(),
            });
        }
        if self.profile.audio_cues.is_empty() {
            return ToolFailure::new(
                "permission_denied",
                "audio cue playback is not enabled by startup policy",
                false,
            )
            .into_result();
        }
        Self::result(&AudioCueListOutput {
            audio_cues: self.profile.audio_cue_summaries(),
        })
    }

    #[tool(
        name = "play_audio_cue",
        description = "Audibly play a startup-approved audio cue returned by list_audio_cues. This is a non-idempotent side effect: success means queue acceptance, not completed or audible playback, so do not repeat it merely because completion is unconfirmed. Omit optional fields to use configured defaults.",
        annotations(title = "Play Audio Cue", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true),
        output_schema = rmcp::handler::server::tool::schema_for_type::<AcceptanceOutput>()
    )]
    async fn play_audio_cue(
        &self,
        Parameters(input): Parameters<PlayAudioCueInput>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.play_audio_cue_as(Caller::of(&context), Parameters(input))
            .await
    }

    #[tool(
        name = "speak_text",
        description = "Audibly speak arbitrary plain text when the user requests spoken output; do not use it merely because the tool is available. This is a non-idempotent side effect: success means queue acceptance, not completed or audible speech, so do not repeat it merely because completion is unconfirmed. Omit optional fields to use configured defaults.",
        annotations(title = "Speak Text Audibly", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true),
        output_schema = rmcp::handler::server::tool::schema_for_type::<AcceptanceOutput>()
    )]
    async fn speak_text(
        &self,
        Parameters(input): Parameters<SpeakTextInput>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        self.speak_text_as(Caller::of(&context), Parameters(input))
            .await
    }
}

impl AgentSpeakServer {
    /// Resolve a web caller's workspace for this call.
    /// Local callers have none, and ignore the argument.
    async fn settle(
        &self,
        caller: Caller,
        argument: Option<String>,
    ) -> Result<Caller, ToolFailure> {
        let Some(web) = caller.web.clone() else {
            return Ok(caller);
        };
        let Some(store) = self.directory.store() else {
            return Err(workspace_failure(WorkspaceRefusal::Unknown));
        };
        let resolved = tokio::task::spawn_blocking(move || {
            store.resolve_workspace(web.principal, web.pinned.as_deref(), argument.as_deref())
        })
        .await;
        match resolved {
            Ok(Ok(Ok((user, workspace)))) => Ok(Caller {
                namespace: Namespace::Workspace(workspace.get()),
                workspace: Some((user, workspace)),
                ..caller
            }),
            Ok(Ok(Err(refusal))) => Err(workspace_failure(refusal)),
            _ => Err(ToolFailure::new(
                "playback_unavailable",
                "the server's store is unavailable",
                true,
            )),
        }
    }

    /// The longest text the speaking engine accepts: an installed engine
    /// chosen by a workspace, or the profile file's engine.
    fn engine_text_limit(&self, installed_engine: bool) -> usize {
        if installed_engine {
            self.profile
                .tts
                .maximum_characters
                .max(WORKSPACE_TEXT_CEILING as usize)
        } else {
            self.profile.tts.maximum_characters
        }
    }

    /// The engine voice the caller's workspace chose; `None`: the profile
    /// file's engine.
    async fn workspace_voice(
        &self,
        caller: &Caller,
    ) -> Result<Option<Arc<EngineVoice>>, ToolFailure> {
        let (Some((_, workspace)), Some(store)) = (caller.workspace, self.directory.store()) else {
            return Ok(None);
        };
        let stored = tokio::task::spawn_blocking(move || store.workspace_voice(workspace))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| {
                ToolFailure::new(
                    "playback_unavailable",
                    "the server's store is unavailable",
                    true,
                )
            })?;
        let Some(stored) = stored else {
            return Ok(None);
        };
        let unavailable = |message: String| ToolFailure::new("voice_unavailable", message, false);
        let installed = crate::engines::installed()
            .and_then(|engines| engines.version(&stored.engine))
            .is_some();
        if !installed {
            return Err(unavailable(format!(
                "this workspace's engine, {}, isn't installed",
                stored.engine
            )));
        }
        crate::engines::engine_voice(&stored, &crate::engines::settings())
            .map(|voice| Some(Arc::new(voice)))
            .map_err(unavailable)
    }

    /// Which workspaces a web caller may name, and the one this call uses.
    async fn workspace_summaries(
        &self,
        caller: &Caller,
    ) -> (Option<WorkspaceSummary>, Vec<WorkspaceSummary>) {
        let (Some(web), Some(store)) = (caller.web.clone(), self.directory.store()) else {
            return (None, Vec::new());
        };
        let current = caller.workspace.map(|(_, workspace)| workspace);
        let usable = tokio::task::spawn_blocking(move || store.usable_workspaces(web.principal))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let summary = |workspace: &crate::store::Workspace| WorkspaceSummary {
            id: workspace.slug.clone(),
            name: workspace.name.clone(),
            is_default: workspace.is_default,
        };
        let this = usable
            .iter()
            .find(|workspace| Some(workspace.id) == current)
            .map(summary);
        let pinned = caller.web.as_ref().is_some_and(|web| web.pinned.is_some());
        let others = if pinned {
            Vec::new()
        } else {
            usable.iter().map(summary).collect()
        };
        (this, others)
    }

    async fn get_audio_capabilities_as(
        &self,
        caller: Caller,
        Parameters(input): Parameters<WorkspaceInput>,
    ) -> CallToolResult {
        let mut capabilities = self.capabilities.as_ref().clone();
        // On the plain address, an agent outside the default workspace
        // still learns which workspaces it may name, and no devices.
        let caller = match self.settle(caller.clone(), input.workspace).await {
            Ok(caller) => caller,
            Err(failure)
                if caller.web.as_ref().is_some_and(|web| web.pinned.is_none())
                    && matches!(failure.code, "workspace_required") =>
            {
                let (_, workspaces) = self.workspace_summaries(&caller).await;
                capabilities.devices = Vec::new();
                capabilities.workspaces = workspaces;
                return Self::result(&capabilities);
            }
            Err(failure) => return failure.into_result(),
        };
        // A workspace's own tools and limits.
        if let Ok(Some((policy, _))) = self.workspace_rules(&caller).await {
            capabilities.tools = self
                .tools_for(caller.clone())
                .await
                .into_iter()
                .map(|tool| tool.name.into_owned())
                .collect();
            capabilities.tools.sort();
            capabilities.permissions.arbitrary_text &= policy.allow_text;
            capabilities.tts.enabled &= policy.allow_text;
            // Limit text length off: only what the engine accepts.
            capabilities.tts.maximum_characters = match policy.maximum_characters {
                Some(limit) => limit as usize,
                None => self
                    .engine_text_limit(matches!(self.workspace_voice(&caller).await, Ok(Some(_)))),
            };
            if let Some(gain) = policy.minimum_gain {
                capabilities.playback.minimum_gain = gain;
            }
            if let Some(gain) = policy.maximum_gain {
                capabilities.playback.maximum_gain = gain;
            }
            capabilities.playback.default_gain =
                workspace_default_gain(Some(&policy), &self.profile.playback);
            capabilities.default_order = policy.default_order;
            capabilities.audio_cues_available = capabilities
                .tools
                .iter()
                .any(|tool| tool == "play_audio_cue");
        }
        let (devices, allowed) = self.directory.snapshot(caller.workspace).await;
        capabilities.devices = devices::summaries(&devices, &allowed);
        let (workspace, workspaces) = self.workspace_summaries(&caller).await;
        capabilities.workspace = workspace;
        capabilities.workspaces = workspaces;
        Self::result(&capabilities)
    }

    async fn cancel_playback_as(
        &self,
        caller: Caller,
        Parameters(input): Parameters<PlaybackIdInput>,
    ) -> CallToolResult {
        let caller = match self.settle(caller, input.workspace.clone()).await {
            Ok(caller) => caller,
            Err(failure) => return failure.into_result(),
        };
        let playback_id = match parse_playback_id(&input.playback_id) {
            Ok(playback_id) => playback_id,
            Err(error) => return error.into_result(),
        };
        // Another workspace's item is as unknown as a made-up ID.
        match self
            .playback
            .cancel_in(playback_id, Some(caller.namespace))
            .await
        {
            Ok(Some(cancellation)) => Self::result(&CancellationOutput {
                playback_id: cancellation.playback_id.to_string(),
                status: playback_state_name(cancellation.state),
                terminal: cancellation.state.is_terminal(),
                cancelled: cancellation.cancelled,
            }),
            Ok(None) => unknown_playback_id().into_result(),
            Err(error) => ToolFailure::from_playback(error).into_result(),
        }
    }

    async fn get_playback_status_as(
        &self,
        caller: Caller,
        Parameters(input): Parameters<PlaybackIdInput>,
    ) -> CallToolResult {
        let caller = match self.settle(caller, input.workspace.clone()).await {
            Ok(caller) => caller,
            Err(failure) => return failure.into_result(),
        };
        let playback_id = match parse_playback_id(&input.playback_id) {
            Ok(playback_id) => playback_id,
            Err(error) => return error.into_result(),
        };
        match self
            .playback
            .status_in(playback_id, Some(caller.namespace))
            .await
        {
            Ok(Some(status)) => Self::result(&PlaybackStatusOutput {
                playback_id: status.playback_id.to_string(),
                status: playback_state_name(status.state),
                terminal: status.state.is_terminal(),
                error_code: (status.state == PlaybackState::Failed)
                    .then_some("playback_unavailable"),
            }),
            Ok(None) => unknown_playback_id().into_result(),
            Err(error) => ToolFailure::from_playback(error).into_result(),
        }
    }

    async fn play_audio_cue_as(
        &self,
        caller: Caller,
        Parameters(input): Parameters<PlayAudioCueInput>,
    ) -> CallToolResult {
        let caller = match self.settle(caller, input.workspace.clone()).await {
            Ok(caller) => caller,
            Err(failure) => return failure.into_result(),
        };
        // A web agent plays from its workspace's soundboards.
        if caller.web.is_some() {
            let items = match self.workspace_rules(&caller).await {
                Ok(rules) => rules.map(|(_, items)| items).unwrap_or_default(),
                Err(failure) => return failure.into_result(),
            };
            let Some(item) = items.into_iter().find(|item| item.slug == input.cue_id) else {
                return ToolFailure::new(
                    "unknown_audio_cue",
                    "no item with this ID on the workspace's soundboards",
                    false,
                )
                .into_result();
            };
            return self.play_board_item(caller, item, input).await;
        }
        let Some(cue) = self
            .profile
            .audio_cues
            .iter()
            .find(|cue| cue.id == input.cue_id)
            .cloned()
        else {
            return ToolFailure::new(
                "unknown_audio_cue",
                "audio cue ID is not present in the startup catalog",
                false,
            )
            .into_result();
        };

        let (gain, concurrency) =
            match self.resolve_playback_options(input.gain, input.concurrency, cue.default_gain) {
                Ok(options) => options,
                Err(error) => return error.into_result(),
            };
        let (kind, text) = (ActivityKind::Cue, Some(cue.id.as_str()));
        let (targets, tag) = match self
            .resolve_devices(&caller, input.device, input.tag, input.reach, kind, text)
            .await
        {
            Ok(found) => found,
            Err(error) => return error.into_result(),
        };
        let device_names = targets
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let playback_id = Uuid::new_v4();
        let history_metadata = HistoryMetadata {
            tool: "play_audio_cue",
            source_kind: match cue.kind {
                AudioCueKind::AudioFile => "cue_audio_file",
                AudioCueKind::Speech => "cue_speech",
            },
            cue_id: Some(cue.id.clone()),
            gain,
            concurrency: concurrency_name(concurrency),
            device: device_names,
            spoken_text: None,
        };
        let mut jobs = Vec::with_capacity(targets.len());
        for (name, target) in targets {
            match self.job_for_audio_cue(playback_id, cue.clone(), gain, target) {
                Ok(job) => jobs.push((name, job)),
                Err(error) => return error.into_result(),
            }
        }

        match self
            .accept(
                &caller,
                playback_id,
                jobs,
                concurrency,
                history_metadata,
                Some(cue.id.clone()),
                tag,
            )
            .await
        {
            Ok(output) => Self::result(&output),
            Err(error) => error.into_result(),
        }
    }

    async fn speak_text_as(
        &self,
        caller: Caller,
        Parameters(input): Parameters<SpeakTextInput>,
    ) -> CallToolResult {
        let caller = match self.settle(caller, input.workspace.clone()).await {
            Ok(caller) => caller,
            Err(failure) => return failure.into_result(),
        };
        let voice = match self.workspace_voice(&caller).await {
            Ok(voice) => voice,
            Err(failure) => return failure.into_result(),
        };
        let rules = match self.workspace_rules(&caller).await {
            Ok(rules) => rules,
            Err(failure) => return failure.into_result(),
        };
        let policy = rules.as_ref().map(|(policy, _)| policy);
        // Play test from the web UI isn't an agent's speech.
        if caller.web.is_some() && policy.is_some_and(|policy| !policy.allow_text) {
            return ToolFailure::new(
                "permission_denied",
                "this workspace doesn't allow speaking any text",
                false,
            )
            .into_result();
        }
        if input.text.trim().is_empty() {
            return ToolFailure::new("text_empty", "text must not be empty", false).into_result();
        }
        let maximum_characters = policy
            .and_then(|policy| policy.maximum_characters)
            .map_or_else(
                || self.engine_text_limit(policy.is_some() && voice.is_some()),
                |limit| limit as usize,
            );
        if input.text.chars().count() > maximum_characters {
            return ToolFailure::new(
                "text_too_long",
                format!("text must contain no more than {maximum_characters} characters"),
                false,
            )
            .into_result();
        }
        let (gain, concurrency) = match self.resolve_playback_options_in(
            input.gain,
            input.concurrency,
            workspace_default_gain(policy, &self.profile.playback),
            policy,
        ) {
            Ok(options) => options,
            Err(error) => return error.into_result(),
        };
        // An installed engine speaks even when the profile's speech is off.
        if !self.profile.permissions.arbitrary_text
            || (voice.is_none() && !self.profile.tts.enabled)
        {
            return ToolFailure::new(
                "permission_denied",
                "arbitrary speech is not enabled by startup policy",
                false,
            )
            .into_result();
        }
        // A workspace on the OS default, which on Linux is an engine that
        // may be missing: say what the user can do.
        if voice.is_none() && self.directory.store().is_some() && !self.os_default().available {
            let any_installed = crate::engines::installed().is_some_and(|engines| {
                crate::engines::MANIFEST
                    .iter()
                    .any(|release| engines.version(release.slug).is_some())
            });
            let message = if any_installed {
                "this workspace has no voice that can speak; the user can choose one on \
                 Agent Speak's web page under the workspace's Settings › Voice"
            } else {
                "no speech engine is set up yet; the user can install one on Agent Speak's \
                 web page under Settings › Engines"
            };
            return ToolFailure::new("voice_unavailable", message, false).into_result();
        }
        let (kind, text) = (ActivityKind::Speech, Some(input.text.as_str()));
        let (targets, tag) = match self
            .resolve_devices(&caller, input.device, input.tag, input.reach, kind, text)
            .await
        {
            Ok(found) => found,
            Err(error) => return error.into_result(),
        };
        let device_names = targets
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let utterance_options: serde_json::Map<String, serde_json::Value> = input
            .utterance_options
            .unwrap_or_default()
            .into_iter()
            .collect();
        // The options agents may pass are the profile engine's.
        if voice.is_some() && !utterance_options.is_empty() {
            return ToolFailure::new(
                "invalid_utterance_options",
                "this workspace's voice takes no utterance options",
                false,
            )
            .into_result();
        }
        if let Err(message) = validate_utterance_options(
            &utterance_options,
            self.utterance_options_schema.as_ref().as_ref(),
        ) {
            return ToolFailure::new("invalid_utterance_options", message, false).into_result();
        }
        let spoken_text = self
            .profile
            .logging
            .history_include_spoken_text
            .then(|| input.text.clone());
        let history_metadata = HistoryMetadata {
            tool: "speak_text",
            source_kind: "arbitrary_text",
            cue_id: None,
            gain,
            concurrency: concurrency_name(concurrency),
            device: device_names,
            spoken_text,
        };
        let playback_id = Uuid::new_v4();
        let jobs = targets
            .into_iter()
            .map(|(name, target)| {
                let job = match &voice {
                    Some(voice) => PlaybackJob::speech_with_voice_to(
                        playback_id,
                        input.text.clone(),
                        voice.clone(),
                        gain as f32,
                        target,
                    ),
                    None => PlaybackJob::speech_with_options_to(
                        playback_id,
                        input.text.clone(),
                        utterance_options.clone(),
                        gain as f32,
                        target,
                    ),
                };
                (name, job)
            })
            .collect();

        match self
            .accept(
                &caller,
                playback_id,
                jobs,
                concurrency,
                history_metadata,
                Some(input.text.clone()),
                tag,
            )
            .await
        {
            Ok(output) => Self::result(&output),
            Err(error) => error.into_result(),
        }
    }

    /// Play a soundboard item: a phrase in the workspace's voice, or an
    /// uploaded sound from the audio folder.
    async fn play_board_item(
        &self,
        caller: Caller,
        item: crate::store::SoundItem,
        input: PlayAudioCueInput,
    ) -> CallToolResult {
        use crate::store::SoundKind;
        let voice = match self.workspace_voice(&caller).await {
            Ok(voice) => voice,
            Err(failure) => return failure.into_result(),
        };
        let policy = match self.workspace_rules(&caller).await {
            Ok(rules) => rules.map(|(policy, _)| policy),
            Err(failure) => return failure.into_result(),
        };
        let (gain, concurrency) = match self.resolve_playback_options_in(
            input.gain,
            input.concurrency,
            workspace_default_gain(policy.as_ref(), &self.profile.playback),
            policy.as_ref(),
        ) {
            Ok(options) => options,
            Err(error) => return error.into_result(),
        };
        let audio = match &item.kind {
            SoundKind::Phrase(_) => {
                if voice.is_none() && !self.profile.tts.enabled {
                    return ToolFailure::new(
                        "playback_unavailable",
                        "this workspace has no voice to speak phrases with",
                        false,
                    )
                    .into_result();
                }
                None
            }
            SoundKind::Sound { file, .. } => {
                let Some(folder) = self.audio_dir() else {
                    return ToolFailure::new(
                        "playback_unavailable",
                        "the server keeps no sounds",
                        false,
                    )
                    .into_result();
                };
                let path = folder.join(file);
                // Checked once up front, so a bad file fails the whole call.
                if let Err(error) = self.prepare_audio(&path) {
                    return error.into_result();
                }
                Some(path)
            }
        };
        let (kind, text) = (ActivityKind::Cue, Some(item.slug.as_str()));
        let (targets, tag) = match self
            .resolve_devices(&caller, input.device, input.tag, input.reach, kind, text)
            .await
        {
            Ok(found) => found,
            Err(error) => return error.into_result(),
        };
        let device_names = targets
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let playback_id = Uuid::new_v4();
        let history_metadata = HistoryMetadata {
            tool: "play_audio_cue",
            source_kind: if audio.is_some() {
                "cue_audio_file"
            } else {
                "cue_speech"
            },
            cue_id: Some(item.slug.clone()),
            gain,
            concurrency: concurrency_name(concurrency),
            device: device_names,
            spoken_text: None,
        };
        let mut jobs = Vec::with_capacity(targets.len());
        for (name, target) in targets {
            let job = match (&item.kind, &audio, &voice) {
                (_, Some(path), _) => match self.prepare_audio(path) {
                    Ok(audio) => PlaybackJob::audio_to(playback_id, audio, gain as f32, target),
                    Err(error) => return error.into_result(),
                },
                (SoundKind::Phrase(text), None, Some(voice)) => PlaybackJob::speech_with_voice_to(
                    playback_id,
                    text.clone(),
                    voice.clone(),
                    gain as f32,
                    target,
                ),
                (SoundKind::Phrase(text), None, None) => {
                    PlaybackJob::speech_to(playback_id, text.clone(), gain as f32, target)
                }
                (SoundKind::Sound { .. }, None, _) => unreachable!("sounds have a path"),
            };
            jobs.push((name, job));
        }
        match self
            .accept(
                &caller,
                playback_id,
                jobs,
                concurrency,
                history_metadata,
                Some(item.slug.clone()),
                tag,
            )
            .await
        {
            Ok(output) => Self::result(&output),
            Err(error) => error.into_result(),
        }
    }

    fn job_for_audio_cue(
        &self,
        playback_id: Uuid,
        cue: AudioCueConfig,
        gain: f64,
        output_target: OutputTarget,
    ) -> Result<PlaybackJob, ToolFailure> {
        match cue.kind {
            AudioCueKind::Speech => cue
                .text
                .map(|text| {
                    PlaybackJob::speech_to(playback_id, text, gain as f32, output_target.clone())
                })
                .ok_or_else(|| {
                    ToolFailure::new(
                        "playback_unavailable",
                        "configured speech cue is unavailable",
                        true,
                    )
                }),
            AudioCueKind::AudioFile => {
                let path = cue.source.ok_or_else(|| {
                    ToolFailure::new(
                        "playback_unavailable",
                        "configured audio-file cue is unavailable",
                        true,
                    )
                })?;
                self.prepare_audio(&path).map(|audio| {
                    PlaybackJob::audio_to(playback_id, audio, gain as f32, output_target)
                })
            }
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AgentSpeakServer {
    async fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ListToolsResult, rmcp::ErrorData> {
        Ok(rmcp::model::ListToolsResult {
            result_type: Some(rmcp::model::ResultType::COMPLETE),
            tools: self.tools_for(Caller::of(&context)).await,
            meta: None,
            next_cursor: None,
            ttl_ms: None,
            cache_scope: None,
        })
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let web = Caller::of(&context).web.is_some();
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        if web {
            self.web_router.call(call).await
        } else {
            self.tool_router.call(call).await
        }
    }

    async fn on_initialized(&self, context: rmcp::service::NotificationContext<RoleServer>) {
        let mut peers = self
            .peers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        peers.retain(|peer| !peer.is_transport_closed());
        peers.push(context.peer);
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new(
            "agent-speak",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(SERVER_INSTRUCTIONS)
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WorkspaceInput {
    #[schemars(
        description = "On the plain server address only: the `id` of one of the workspaces listed by get_audio_capabilities. Omit for the default workspace"
    )]
    workspace: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlaybackIdInput {
    #[schemars(description = "Playback identifier returned by an accepted playback tool call")]
    playback_id: String,
    #[schemars(
        description = "On the plain server address only: the `id` of one of the workspaces listed by get_audio_capabilities. Omit for the default workspace"
    )]
    workspace: Option<String>,
}

/// One name, or an ordered list of them.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
enum Names {
    One(String),
    Many(Vec<String>),
}

#[cfg(test)]
impl From<&str> for Names {
    fn from(name: &str) -> Self {
        Self::One(name.to_owned())
    }
}

impl Names {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(name) => vec![name],
            Self::Many(names) => names,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlayAudioCueInput {
    #[schemars(description = "Startup-approved audio cue identifier returned by list_audio_cues")]
    cue_id: String,
    #[schemars(
        description = "Omit for the cue default; otherwise use a normalized gain within the advertised policy range"
    )]
    gain: Option<f64>,
    #[schemars(
        description = "Omit for the configured default; on each device, enqueue waits behind what it is playing, interrupt stops what it is playing first, and mix plays alongside up to the advertised stream limit"
    )]
    concurrency: Option<PolicyConcurrency>,
    #[schemars(
        description = "A device's `id` or `name` from get_audio_capabilities (prefer the `id`), or an ordered list of them. Give this or `tag`, not both; give neither to use the user's default order"
    )]
    device: Option<Names>,
    #[schemars(
        description = "A tag, meaning every listening device carrying it, or an ordered list of tags. Give this or `device`, not both; give neither to use the user's default order"
    )]
    tag: Option<Names>,
    #[schemars(
        description = "Omit for `first`: the first entry of the list (or default order) that can play now gets the item. `all`: every entry that can play now gets it"
    )]
    reach: Option<Reach>,
    #[schemars(
        description = "On the plain server address only: the `id` of one of the workspaces listed by get_audio_capabilities. Omit for the default workspace"
    )]
    workspace: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpeakTextInput {
    #[schemars(
        description = "Exact plain text to speak audibly within the advertised character limit; SSML is not interpreted"
    )]
    text: String,
    #[schemars(
        description = "Provider-defined per-utterance controls explicitly granted at startup"
    )]
    utterance_options: Option<BTreeMap<String, serde_json::Value>>,
    #[schemars(
        description = "Omit for the configured default; otherwise use a normalized gain within the advertised policy range"
    )]
    gain: Option<f64>,
    #[schemars(
        description = "Omit for the configured default; on each device, enqueue waits behind what it is playing, interrupt stops what it is playing first, and mix plays alongside up to the advertised stream limit"
    )]
    concurrency: Option<PolicyConcurrency>,
    #[schemars(
        description = "A device's `id` or `name` from get_audio_capabilities (prefer the `id`), or an ordered list of them. Give this or `tag`, not both; give neither to use the user's default order"
    )]
    device: Option<Names>,
    #[schemars(
        description = "A tag, meaning every listening device carrying it, or an ordered list of tags. Give this or `device`, not both; give neither to use the user's default order"
    )]
    tag: Option<Names>,
    #[schemars(
        description = "Omit for `first`: the first entry of the list (or default order) that can play now gets the item. `all`: every entry that can play now gets it"
    )]
    reach: Option<Reach>,
    #[schemars(
        description = "On the plain server address only: the `id` of one of the workspaces listed by get_audio_capabilities. Omit for the default workspace"
    )]
    workspace: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct AcceptanceOutput {
    playback_id: String,
    status: &'static str,
    /// The IDs of the devices it plays on.
    devices: Vec<String>,
    accepted_at: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct PlaybackStatusOutput {
    playback_id: String,
    status: &'static str,
    terminal: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<&'static str>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct CancellationOutput {
    playback_id: String,
    status: &'static str,
    terminal: bool,
    cancelled: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct AudioCueListOutput {
    audio_cues: Vec<crate::config::AudioCueSummary>,
}

#[derive(Debug)]
struct ToolFailure {
    code: &'static str,
    message: String,
    retryable: bool,
}

impl ToolFailure {
    fn new(code: &'static str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
        }
    }

    fn from_playback(error: PlaybackError) -> Self {
        match error {
            PlaybackError::QueueFull => Self::new("queue_full", "the playback queue is full", true),
            PlaybackError::ActorBusy => Self::new(
                "request_not_accepted",
                "the playback service is busy; retry later",
                true,
            ),
            PlaybackError::ActorClosed | PlaybackError::Backend(_) => Self::new(
                "playback_unavailable",
                "the playback backend is unavailable",
                true,
            ),
            PlaybackError::OutputUnavailable(_) => Self::new(
                "output_unavailable",
                "the selected output target is unavailable",
                true,
            ),
            PlaybackError::OpenFile(_) | PlaybackError::NotRegularFile => {
                Self::new("invalid_path", "audio file could not be opened", false)
            }
            PlaybackError::UnsupportedAudio => {
                Self::new("unsupported_audio", "audio format is not supported", false)
            }
            PlaybackError::DurationUnknown => Self::new(
                "duration_unknown",
                "audio duration could not be determined",
                false,
            ),
            PlaybackError::AudioTooLong => Self::new(
                "audio_too_long",
                "audio exceeds playback.maximum_audio_seconds",
                false,
            ),
        }
    }

    fn into_result(self) -> CallToolResult {
        let detail = json!({
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
        });
        CallToolResult::structured_error(json!({ "error": detail }))
    }
}

fn parse_playback_id(value: &str) -> Result<Uuid, ToolFailure> {
    Uuid::parse_str(value).map_err(|_| {
        ToolFailure::new(
            "invalid_playback_id",
            "playback_id must be a valid UUID returned by a playback tool",
            false,
        )
    })
}

fn unknown_playback_id() -> ToolFailure {
    ToolFailure::new(
        "unknown_playback_id",
        "playback ID is not known to this server or is no longer retained",
        false,
    )
}

/// Perform decoder and duration checks shared by `validate` and server startup
/// without opening an output device.
pub fn preflight_config_media(profile: &ProfileConfig) -> Result<(), ServerStartupError> {
    for cue in &profile.audio_cues {
        if cue.kind != AudioCueKind::AudioFile {
            continue;
        }
        let Some(path) = cue.source.as_ref() else {
            continue;
        };
        prepare_audio_path(path, duration_limit(profile)).map_err(|source| {
            ServerStartupError::AudioCuePreflight {
                cue_id: cue.id.clone(),
                source,
            }
        })?;
    }
    Ok(())
}

/// A workspace's default volume, else the profile's, kept inside the
/// workspace's allowed range.
fn workspace_default_gain(
    policy: Option<&crate::store::WorkspacePolicy>,
    playback: &crate::config::PlaybackConfig,
) -> f64 {
    let Some(policy) = policy else {
        return playback.default_gain;
    };
    let low = policy.minimum_gain.unwrap_or(playback.minimum_gain);
    let high = policy.maximum_gain.unwrap_or(playback.maximum_gain);
    let default = policy.default_gain.unwrap_or(playback.default_gain);
    if low <= high {
        default.clamp(low, high)
    } else {
        default
    }
}

/// Settings › Server › Longest sound, else the profile's.
fn duration_limit(profile: &ProfileConfig) -> Option<Duration> {
    let seconds = crate::web::settings::server()
        .longest_sound_seconds
        .unwrap_or(profile.playback.maximum_audio_seconds);
    (seconds != 0).then(|| Duration::from_secs(seconds))
}

fn prepare_audio_path(
    path: &Path,
    maximum_duration: Option<Duration>,
) -> Result<PreparedAudio, PlaybackError> {
    let file = open_audio_file(path).map_err(|error| PlaybackError::OpenFile(error.to_string()))?;
    prepare_opened_audio(file, path, maximum_duration)
}

#[cfg(target_os = "macos")]
fn open_audio_file(path: &Path) -> std::io::Result<File> {
    // A read-only open of a FIFO can otherwise block before the retained
    // descriptor's regular-file type can be checked.
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(target_os = "macos"))]
fn open_audio_file(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

fn prepare_opened_audio(
    file: File,
    requested: &Path,
    maximum_duration: Option<Duration>,
) -> Result<PreparedAudio, PlaybackError> {
    let metadata = file
        .metadata()
        .map_err(|error| PlaybackError::OpenFile(error.to_string()))?;
    if !metadata.is_file() {
        return Err(PlaybackError::NotRegularFile);
    }
    let final_path = opened_file_path(&file, requested)
        .map_err(|error| PlaybackError::OpenFile(error.to_string()))?;
    if !is_local_absolute_input(&final_path) {
        return Err(PlaybackError::OpenFile(
            "network and device paths are not supported".into(),
        ));
    }
    if !opened_file_is_local(&file).map_err(|error| PlaybackError::OpenFile(error.to_string()))? {
        return Err(PlaybackError::OpenFile(
            "network filesystems are not supported".into(),
        ));
    }
    set_opened_file_blocking(&file).map_err(|error| PlaybackError::OpenFile(error.to_string()))?;
    PreparedAudio::from_file(file, maximum_duration)
}

fn concurrency_name(mode: ConcurrencyMode) -> &'static str {
    match mode {
        ConcurrencyMode::Enqueue => "enqueue",
        ConcurrencyMode::Interrupt => "interrupt",
        ConcurrencyMode::Mix => "mix",
    }
}

fn playback_state_name(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Accepted => "accepted",
        PlaybackState::Playing => "playing",
        PlaybackState::Completed => "completed",
        PlaybackState::Interrupted => "interrupted",
        PlaybackState::Failed => "failed",
    }
}

#[cfg(windows)]
fn opened_file_path(file: &File, _requested: &Path) -> std::io::Result<PathBuf> {
    let handle = HANDLE(file.as_raw_handle());
    let mut buffer = vec![0_u16; 260];
    loop {
        // SAFETY: `handle` is borrowed from a live `File`, and the Windows API
        // writes at most the provided slice length. The file remains owned by
        // the caller for the duration of this call.
        let length =
            unsafe { GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_NORMALIZED) };
        if length == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let length = length as usize;
        if length < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..length])));
        }
        buffer.resize(length, 0);
    }
}

#[cfg(target_os = "macos")]
fn opened_file_path(_file: &File, requested: &Path) -> std::io::Result<PathBuf> {
    // Locality is inspected from the retained descriptor below. Returning the
    // already-validated absolute input avoids reopening or resolving a mutable
    // path after the target object has been opened.
    Ok(requested.to_owned())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn opened_file_path(_file: &File, requested: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(requested)
}

#[cfg(target_os = "macos")]
fn opened_file_is_local(file: &File) -> std::io::Result<bool> {
    let mut status = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `file` owns a live descriptor, and `fstatfs` initializes the
    // complete `statfs` value on success before `assume_init` is reached.
    if unsafe { libc::fstatfs(file.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let status = unsafe { status.assume_init() };
    Ok(macos_mount_flags_are_local(status.f_flags))
}

#[cfg(target_os = "macos")]
fn macos_mount_flags_are_local(flags: u32) -> bool {
    flags & libc::MNT_LOCAL as u32 != 0
}

#[cfg(target_os = "macos")]
fn set_opened_file_blocking(file: &File) -> std::io::Result<()> {
    let descriptor = file.as_raw_fd();
    // SAFETY: `descriptor` is borrowed from the live retained file. F_GETFL
    // reads its status flags and F_SETFL changes only O_NONBLOCK on that same
    // descriptor after the regular-file check has succeeded.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags == -1 {
        return Err(std::io::Error::last_os_error());
    }
    if flags & libc::O_NONBLOCK != 0
        && unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags & !libc::O_NONBLOCK) } == -1
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn set_opened_file_blocking(_file: &File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn opened_file_is_local(_file: &File) -> std::io::Result<bool> {
    Ok(true)
}

#[cfg(windows)]
fn is_local_absolute_input(path: &Path) -> bool {
    use std::path::{Component, Prefix};

    path.is_absolute()
        && matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        )
}

#[cfg(not(windows))]
fn is_local_absolute_input(path: &Path) -> bool {
    path.is_absolute()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{BuiltInConfigOverrides, ConfigOrigin, built_in_config, parse_config},
        playback::{CompletionNotifier, PlaybackBackend},
    };
    use rmcp::{ClientHandler, ServiceExt, model::CallToolRequestParams};
    use std::fs;

    const SYSTEM_OUTPUTS: &str = r#"[[outputs.devices]]
name = "system"
kind = "device"
device_id = "test:speakers"
tags = ["default"]
"#;

    struct NoopBackend;

    impl PlaybackBackend for NoopBackend {
        fn start(
            &mut self,
            _job: PlaybackJob,
            completion: CompletionNotifier,
        ) -> Result<(), PlaybackError> {
            completion.complete();
            Ok(())
        }

        fn stop(&mut self, _playback_id: Uuid) -> Result<(), PlaybackError> {
            Ok(())
        }
    }

    struct FailingBackend;

    impl PlaybackBackend for FailingBackend {
        fn start(
            &mut self,
            _job: PlaybackJob,
            completion: CompletionNotifier,
        ) -> Result<(), PlaybackError> {
            completion.fail("provider secret diagnostic");
            Ok(())
        }

        fn stop(&mut self, _playback_id: Uuid) -> Result<(), PlaybackError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct HoldingBackend {
        completion: Option<CompletionNotifier>,
    }

    impl PlaybackBackend for HoldingBackend {
        fn start(
            &mut self,
            _job: PlaybackJob,
            completion: CompletionNotifier,
        ) -> Result<(), PlaybackError> {
            self.completion = Some(completion);
            Ok(())
        }

        fn stop(&mut self, _playback_id: Uuid) -> Result<(), PlaybackError> {
            self.completion.take();
            Ok(())
        }
    }

    #[derive(Default)]
    struct StopFailingBackend {
        completion: Option<CompletionNotifier>,
    }

    impl PlaybackBackend for StopFailingBackend {
        fn start(
            &mut self,
            _job: PlaybackJob,
            completion: CompletionNotifier,
        ) -> Result<(), PlaybackError> {
            self.completion = Some(completion);
            Ok(())
        }

        fn stop(&mut self, _playback_id: Uuid) -> Result<(), PlaybackError> {
            Err(PlaybackError::Backend(
                "private backend cancellation diagnostic".to_owned(),
            ))
        }
    }

    fn default_server() -> AgentSpeakServer {
        let config = built_in_config(BuiltInConfigOverrides::default()).unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(NoopBackend)).unwrap();
        AgentSpeakServer::from_parts(config, playback, None, DeviceStreams::default())
    }

    fn profile_server(source: &str, base: &Path) -> AgentSpeakServer {
        let config = parse_config(source, base, ConfigOrigin::BuiltInDefaults).unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(NoopBackend)).unwrap();
        AgentSpeakServer::from_parts(config, playback, None, DeviceStreams::default())
    }

    fn profile_source(arbitrary_text: bool, cue: bool) -> String {
        let cue = if cue {
            r#"
[[audio_cues]]
id = "attention"
kind = "speech"
text = "Attention is needed."
description = ""
default_gain = 0.4
"#
        } else {
            ""
        };
        format!(
            r#"
schema_version = 2
profile_name = "contract-test"

[permissions]
arbitrary_text = {arbitrary_text}
arbitrary_local_audio = false

[playback]
minimum_gain = 0.0
maximum_gain = 0.7
default_gain = 0.4
default_concurrency = "enqueue"
allowed_concurrency = ["enqueue", "interrupt"]
maximum_queue_items = 16
maximum_mix_streams = 2
maximum_audio_seconds = 0

{SYSTEM_OUTPUTS}

[tts]
enabled = true
provider = "system"
maximum_characters = 300

[tts.provider_options]
voice_id = ""

[logging]
level = "warning"
history_enabled = false
history_include_spoken_text = false
{cue}
"#
        )
    }

    fn utterance_schema() -> serde_json::Value {
        json!({
            "$schema":"https://json-schema.org/draft/2020-12/schema",
            "type":"object",
            "additionalProperties":false,
            "maxProperties":1,
            "properties":{
                "speed":{
                    "type":"number",
                    "minimum":0.5,
                    "maximum":2.0,
                    "title":"Speaking speed",
                    "description":"Relative speaking speed for this utterance.",
                    "x-utterpipe":{
                        "default_behavior":"Omission uses configured speed.",
                        "use_when":"Use for deliberately faster or slower delivery.",
                        "omit_when":"Omit when configured speed is suitable.",
                        "unit":"ratio"
                    }
                }
            }
        })
    }

    #[test]
    fn built_in_config_exposes_only_capabilities_and_speech() {
        assert_eq!(
            default_server().registered_tool_names(),
            vec![
                "cancel_playback",
                "get_audio_capabilities",
                "get_playback_status",
                "speak_text"
            ]
        );
    }

    #[test]
    fn profile_matrix_shapes_the_complete_tool_surface() {
        let directory = tempfile::tempdir().unwrap();
        let all = profile_server(&profile_source(true, true), directory.path());
        assert_eq!(
            all.registered_tool_names(),
            vec![
                "cancel_playback",
                "get_audio_capabilities",
                "get_playback_status",
                "list_audio_cues",
                "play_audio_cue",
                "speak_text",
            ]
        );

        let inspection_only = profile_server(&profile_source(false, false), directory.path());
        assert_eq!(
            inspection_only.registered_tool_names(),
            vec![
                "cancel_playback",
                "get_audio_capabilities",
                "get_playback_status"
            ]
        );
    }

    #[test]
    fn mix_policy_maps_to_the_actor_and_advertises_its_stream_limit() {
        let directory = tempfile::tempdir().unwrap();
        let source = profile_source(true, false)
            .replace(
                "default_concurrency = \"enqueue\"",
                "default_concurrency = \"mix\"",
            )
            .replace(
                "allowed_concurrency = [\"enqueue\", \"interrupt\"]",
                "allowed_concurrency = [\"enqueue\", \"interrupt\", \"mix\"]",
            )
            .replace("maximum_mix_streams = 2", "maximum_mix_streams = 3");
        let server = profile_server(&source, directory.path());

        assert_eq!(server.capabilities.playback.maximum_mix_streams, 3);
        assert_eq!(
            server.resolve_playback_options(None, None, 0.4).unwrap().1,
            ConcurrencyMode::Mix
        );
        assert_eq!(
            server
                .resolve_playback_options(Some(0.3), Some(PolicyConcurrency::Mix), 0.4)
                .unwrap(),
            (0.3, ConcurrencyMode::Mix)
        );
    }

    #[test]
    fn http_callers_resolve_a_workspace_per_call_and_local_callers_act_locally() {
        assert_eq!(Caller::from_parts(None).namespace, Namespace::Local);
        let (mut parts, ()) = axum::http::Request::new(()).into_parts();
        assert_eq!(Caller::from_parts(Some(&parts)).namespace, Namespace::Local);

        // A web caller reaches nothing until its call resolves a workspace.
        parts.extensions.insert(McpCaller {
            principal: crate::store::Principal::Guest,
            pinned: None,
        });
        let caller = Caller::from_parts(Some(&parts));
        assert!(caller.web.is_some());
        assert_eq!(caller.workspace, None);
    }

    #[tokio::test]
    async fn devices_resolve_by_name_or_tag_without_exposing_hardware_ids() {
        let directory = tempfile::tempdir().unwrap();
        let source = profile_source(true, false).replace(
            SYSTEM_OUTPUTS,
            r#"[[outputs.devices]]
name = "speakers"
kind = "device"
device_id = "test:speakers"
tags = ["office"]

[[outputs.devices]]
name = "desk"
kind = "device"
device_id = "wasapi:private-endpoint-id"
tags = ["office"]
"#,
        );
        let server = profile_server(&source, directory.path());

        let code =
            |result: Result<Vec<(String, OutputTarget)>, ToolFailure>| result.unwrap_err().code;
        // With no default order, a call must say where to play.
        assert_eq!(
            code(server.resolve_targets(None, None).await),
            "invalid_selector"
        );
        let speakers = || {
            vec![(
                "speakers".to_owned(),
                OutputTarget::DeviceId("test:speakers".into()),
            )]
        };
        assert_eq!(
            server
                .resolve_targets(Some("speakers".into()), None)
                .await
                .unwrap(),
            speakers()
        );
        // Configured, but that hardware isn't on this host: known, not
        // listening (outputs are discovered; the profile only overrides).
        assert_eq!(
            code(server.resolve_targets(Some("desk".into()), None).await),
            "nothing_listening"
        );
        assert_eq!(
            code(server.resolve_targets(Some("garage".into()), None).await),
            "unknown_device"
        );
        assert_eq!(
            code(server.resolve_targets(None, Some("kitchen".into())).await),
            "nothing_listening"
        );
        assert_eq!(
            code(
                server
                    .resolve_targets(Some("desk".into()), Some("office".into()))
                    .await
            ),
            "invalid_selector"
        );
        // A tag reaches every listening device carrying it.
        assert_eq!(
            server
                .resolve_targets(None, Some("office".into()))
                .await
                .unwrap(),
            speakers()
        );

        let listed = server
            .get_audio_capabilities_as(Caller::LOCAL, Parameters(WorkspaceInput::default()))
            .await;
        let json = serde_json::to_string(&listed.structured_content).unwrap();
        assert!(json.contains("\"id\":\"speakers\""));
        assert!(
            !json.contains("\"id\":\"desk\""),
            "only devices that can play now are listed"
        );
        assert!(
            !json.contains("wasapi") && !json.contains("test:speakers"),
            "hardware IDs never reach the model"
        );
    }

    /// A call may list where to play, in order, and the first that can
    /// play gets it; a call that names nothing uses the profile's default
    /// order. The result says which devices it plays on.
    #[tokio::test]
    async fn a_call_falls_back_through_a_list_or_the_default_order() {
        let directory = tempfile::tempdir().unwrap();
        let outputs = r#"[outputs]
default_order = [{ device = "desk" }, { tag = "office" }]

[[outputs.devices]]
name = "speakers"
kind = "device"
device_id = "test:speakers"
tags = ["office"]

[[outputs.devices]]
name = "desk"
kind = "device"
device_id = "wasapi:private-endpoint-id"
"#;
        let source = profile_source(true, false).replace(SYSTEM_OUTPUTS, outputs);
        let server = profile_server(&source, directory.path());
        let speak = |device: Option<Names>| {
            let server = server.clone();
            async move {
                server
                    .speak_text_as(
                        Caller::LOCAL,
                        Parameters(SpeakTextInput {
                            workspace: None,
                            text: "Build finished.".to_owned(),
                            utterance_options: None,
                            gain: None,
                            concurrency: None,
                            device,
                            tag: None,
                            reach: None,
                        }),
                    )
                    .await
                    .structured_content
                    .unwrap()
            }
        };

        // `desk` isn't on this host, so the list falls back to `speakers`.
        let listed = speak(Some(Names::Many(vec!["desk".into(), "speakers".into()]))).await;
        assert_eq!(listed["status"], "accepted");
        assert_eq!(listed["devices"], json!(["speakers"]));
        // Naming nothing: the default order, `desk` then the `office` tag.
        let defaulted = speak(None).await;
        assert_eq!(defaulted["devices"], json!(["speakers"]));
        // When no entry can play, each reason is given.
        let refused = speak(Some(Names::Many(vec!["garage".into(), "desk".into()]))).await;
        assert_eq!(refused["error"]["code"], "nothing_listening");
        assert_eq!(refused["error"]["retryable"], true);
        assert_eq!(
            refused["error"]["message"],
            "there is no device `garage`; no device `desk` is listening"
        );
        // The capabilities show the default order.
        let capabilities = server
            .get_audio_capabilities_as(Caller::LOCAL, Parameters(WorkspaceInput::default()))
            .await
            .structured_content
            .unwrap();
        assert_eq!(
            capabilities["default_order"],
            json!([{ "device": "desk" }, { "tag": "office" }])
        );
    }

    /// Without a default order, a call must still say where to play.
    #[tokio::test]
    async fn without_a_default_order_a_call_must_say_where() {
        let server = default_server();
        let refused = server
            .speak_text_as(
                Caller::LOCAL,
                Parameters(SpeakTextInput {
                    workspace: None,
                    text: "Build finished.".to_owned(),
                    utterance_options: None,
                    gain: None,
                    concurrency: None,
                    device: None,
                    tag: None,
                    reach: None,
                }),
            )
            .await
            .structured_content
            .unwrap();
        assert_eq!(refused["error"]["code"], "invalid_selector");
    }

    #[tokio::test]
    async fn playback_status_is_read_only_bounded_and_sanitized() {
        let server = default_server();
        let accepted = server
            .speak_text_as(
                Caller::LOCAL,
                Parameters(SpeakTextInput {
                    workspace: None,
                    text: "status secret marker".to_owned(),
                    utterance_options: None,
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        let playback_id = accepted.structured_content.unwrap()["playback_id"]
            .as_str()
            .unwrap()
            .to_owned();

        let terminal = tokio::time::timeout(crate::test_support::WAIT, async {
            loop {
                let status = server
                    .get_playback_status_as(
                        Caller::LOCAL,
                        Parameters(PlaybackIdInput {
                            workspace: None,
                            playback_id: playback_id.clone(),
                        }),
                    )
                    .await;
                let output = status.structured_content.unwrap();
                if output["terminal"] == true {
                    break output;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("playback status did not reach a terminal state");
        assert_eq!(terminal["playback_id"], playback_id);
        assert_eq!(terminal["status"], "completed");
        assert_eq!(terminal["terminal"], true);
        assert!(terminal.get("error_code").is_none());
        let serialized = terminal.to_string();
        assert!(!serialized.contains("status secret marker"));
        assert!(!serialized.contains("path"));

        let invalid = server
            .get_playback_status_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id: "not-a-uuid".to_owned(),
                }),
            )
            .await;
        assert_eq!(invalid.is_error, Some(true));
        assert_eq!(
            invalid.structured_content.unwrap()["error"]["code"],
            "invalid_playback_id"
        );

        let unknown = server
            .get_playback_status_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id: Uuid::new_v4().to_string(),
                }),
            )
            .await;
        assert_eq!(unknown.is_error, Some(true));
        assert_eq!(
            unknown.structured_content.unwrap()["error"]["code"],
            "unknown_playback_id"
        );
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_stops_active_playback_and_is_idempotent() {
        let config = built_in_config(BuiltInConfigOverrides::default()).unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(HoldingBackend::default())).unwrap();
        let server = AgentSpeakServer::from_parts(config, playback, None, DeviceStreams::default());
        let accepted = server
            .speak_text_as(
                Caller::LOCAL,
                Parameters(SpeakTextInput {
                    workspace: None,
                    text: "cancellation privacy marker".to_owned(),
                    utterance_options: None,
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        let playback_id = accepted.structured_content.unwrap()["playback_id"]
            .as_str()
            .unwrap()
            .to_owned();

        let cancelled = server
            .cancel_playback_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id: playback_id.clone(),
                }),
            )
            .await;
        assert_eq!(cancelled.is_error, Some(false));
        let output = cancelled.structured_content.unwrap();
        assert_eq!(output["playback_id"], playback_id);
        assert_eq!(output["status"], "interrupted");
        assert_eq!(output["terminal"], true);
        assert_eq!(output["cancelled"], true);
        assert!(!output.to_string().contains("cancellation privacy marker"));

        let repeated = server
            .cancel_playback_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id: playback_id.clone(),
                }),
            )
            .await
            .structured_content
            .unwrap();
        assert_eq!(repeated["status"], "interrupted");
        assert_eq!(repeated["cancelled"], false);

        let status = server
            .get_playback_status_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id,
                }),
            )
            .await
            .structured_content
            .unwrap();
        assert_eq!(status["status"], "interrupted");

        for invalid_id in ["not-a-uuid".to_owned(), Uuid::new_v4().to_string()] {
            let rejected = server
                .cancel_playback_as(
                    Caller::LOCAL,
                    Parameters(PlaybackIdInput {
                        workspace: None,
                        playback_id: invalid_id,
                    }),
                )
                .await;
            assert_eq!(rejected.is_error, Some(true));
            let code = rejected.structured_content.unwrap()["error"]["code"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(matches!(
                code.as_str(),
                "invalid_playback_id" | "unknown_playback_id"
            ));
        }
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_failure_is_sanitized_and_preserves_observed_state() {
        let config = built_in_config(BuiltInConfigOverrides::default()).unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(StopFailingBackend::default())).unwrap();
        let server = AgentSpeakServer::from_parts(config, playback, None, DeviceStreams::default());
        let accepted = server
            .speak_text_as(
                Caller::LOCAL,
                Parameters(SpeakTextInput {
                    workspace: None,
                    text: "private spoken text".to_owned(),
                    utterance_options: None,
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        let playback_id = accepted.structured_content.unwrap()["playback_id"]
            .as_str()
            .unwrap()
            .to_owned();

        let rejected = server
            .cancel_playback_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id: playback_id.clone(),
                }),
            )
            .await;
        assert_eq!(rejected.is_error, Some(true));
        let output = rejected.structured_content.unwrap();
        assert_eq!(output["error"]["code"], "playback_unavailable");
        let serialized = output.to_string();
        assert!(!serialized.contains("private backend cancellation diagnostic"));
        assert!(!serialized.contains("private spoken text"));

        let status = server
            .get_playback_status_as(
                Caller::LOCAL,
                Parameters(PlaybackIdInput {
                    workspace: None,
                    playback_id,
                }),
            )
            .await
            .structured_content
            .unwrap();
        assert_eq!(status["status"], "playing");
        assert_eq!(status["terminal"], false);
        assert!(server.shutdown().await.is_err());
    }

    #[tokio::test]
    async fn failed_playback_status_exposes_only_a_stable_error_code() {
        let config = built_in_config(BuiltInConfigOverrides::default()).unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(FailingBackend)).unwrap();
        let server = AgentSpeakServer::from_parts(config, playback, None, DeviceStreams::default());
        let accepted = server
            .speak_text_as(
                Caller::LOCAL,
                Parameters(SpeakTextInput {
                    workspace: None,
                    text: "private spoken text".to_owned(),
                    utterance_options: None,
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        let playback_id = accepted.structured_content.unwrap()["playback_id"]
            .as_str()
            .unwrap()
            .to_owned();

        let terminal = tokio::time::timeout(crate::test_support::WAIT, async {
            loop {
                let status = server
                    .get_playback_status_as(
                        Caller::LOCAL,
                        Parameters(PlaybackIdInput {
                            workspace: None,
                            playback_id: playback_id.clone(),
                        }),
                    )
                    .await
                    .structured_content
                    .unwrap();
                if status["terminal"] == true {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("failed playback status did not become terminal");
        assert_eq!(terminal["status"], "failed");
        assert_eq!(terminal["error_code"], "playback_unavailable");
        let serialized = terminal.to_string();
        assert!(!serialized.contains("provider secret diagnostic"));
        assert!(!serialized.contains("private spoken text"));
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cue_audio_bytes_are_repreflighted_on_every_call() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mutable.wav");
        fs::write(&path, silent_wav()).unwrap();
        let source = format!(
            "{}\n[[audio_cues]]\nid = \"mutable\"\nkind = \"audio_file\"\nsource = \"mutable.wav\"\ndescription = \"\"\ndefault_gain = 0.4\n",
            profile_source(false, false)
        );
        let server = profile_server(&source, directory.path());

        fs::write(&path, b"MZ untrusted non-audio payload").unwrap();
        let rejected = server
            .play_audio_cue_as(
                Caller::LOCAL,
                Parameters(PlayAudioCueInput {
                    workspace: None,
                    cue_id: "mutable".into(),
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        assert_eq!(rejected.is_error, Some(true));
        assert_eq!(
            rejected.structured_content.unwrap()["error"]["code"],
            "unsupported_audio"
        );

        fs::write(&path, silent_wav()).unwrap();
        let accepted = server
            .play_audio_cue_as(
                Caller::LOCAL,
                Parameters(PlayAudioCueInput {
                    workspace: None,
                    cue_id: "mutable".into(),
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        assert_eq!(accepted.is_error, Some(false));
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn opted_in_history_records_arbitrary_speech_without_blocking_acceptance() {
        let directory = tempfile::tempdir().unwrap();
        let source = profile_source(true, false).replace(
            "history_enabled = false\nhistory_include_spoken_text = false",
            "history_enabled = true\nhistory_path = \"history.jsonl\"\nhistory_include_spoken_text = true",
        );
        let config =
            parse_config(&source, directory.path(), ConfigOrigin::BuiltInDefaults).unwrap();
        let history_path = config.profile().logging.history_path.clone().unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(NoopBackend)).unwrap();
        let history = HistoryRecorder::start(&history_path, playback.subscribe()).unwrap();
        let mut server =
            AgentSpeakServer::from_parts(config, playback, None, DeviceStreams::default());
        server.history = Some(history);

        let result = server
            .speak_text_as(
                Caller::LOCAL,
                Parameters(SpeakTextInput {
                    workspace: None,
                    text: "integration secret marker".to_owned(),
                    utterance_options: None,
                    gain: None,
                    concurrency: None,
                    device: Some("system".into()),
                    tag: None,
                    reach: None,
                }),
            )
            .await;
        assert_eq!(result.is_error, Some(false));
        server.shutdown().await.unwrap();

        let records = fs::read_to_string(history_path).unwrap();
        assert!(records.contains("\"tool\":\"speak_text\""));
        assert!(records.contains("integration secret marker"));
    }

    fn silent_wav() -> Vec<u8> {
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&38_u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&8_000_u32.to_le_bytes());
        wav.extend_from_slice(&16_000_u32.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&2_u32.to_le_bytes());
        wav.extend_from_slice(&0_i16.to_le_bytes());
        wav
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unc_and_device_paths_before_filesystem_access() {
        assert!(!is_local_absolute_input(Path::new(
            r"\\server\share\sound.wav"
        )));
        assert!(!is_local_absolute_input(Path::new(r"\\.\C:\sound.wav")));
        assert!(is_local_absolute_input(Path::new(r"C:\sound.wav")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_checks_locality_from_the_opened_filesystem() {
        assert!(macos_mount_flags_are_local(libc::MNT_LOCAL as u32));
        assert!(!macos_mount_flags_are_local(0));

        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(opened_file_is_local(file.as_file()).unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_retained_handle_does_not_depend_on_the_path_after_open() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("retained.wav");
        fs::write(&path, silent_wav()).unwrap();
        let file = File::open(&path).unwrap();
        fs::remove_file(&path).unwrap();

        let prepared = prepare_opened_audio(file, &path, Some(Duration::from_secs(1))).unwrap();
        assert_eq!(prepared.info().format, crate::playback::AudioFormat::Wav);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_rejects_directories_and_special_files() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            prepare_audio_path(directory.path(), None).unwrap_err(),
            PlaybackError::NotRegularFile
        );
        assert_eq!(
            prepare_audio_path(Path::new("/dev/null"), None).unwrap_err(),
            PlaybackError::NotRegularFile
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_rejects_a_fifo_without_blocking_during_open() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt, time::Instant};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audio.fifo");
        let native_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `native_path` is a NUL-terminated path owned for this call.
        assert_eq!(unsafe { libc::mkfifo(native_path.as_ptr(), 0o600) }, 0);

        let started = Instant::now();
        assert_eq!(
            prepare_audio_path(&path, None).unwrap_err(),
            PlaybackError::NotRegularFile
        );
        // Refused without waiting for a writer, which would never come.
        assert!(started.elapsed() < crate::test_support::WAIT);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_follows_a_symlink_once_and_retains_the_opened_file() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target.wav");
        let link = directory.path().join("link.wav");
        fs::write(&target, silent_wav()).unwrap();
        symlink(&target, &link).unwrap();

        let prepared = prepare_audio_path(&link, Some(Duration::from_secs(1))).unwrap();
        assert_eq!(prepared.info().format, crate::playback::AudioFormat::Wav);
    }

    #[derive(Clone, Default)]
    struct TestClient;

    impl ClientHandler for TestClient {}

    #[tokio::test]
    async fn mcp_lists_policy_shaped_tools_and_returns_structured_results() {
        let server = default_server();
        let control = server.clone();
        let (server_transport, client_transport) = tokio::io::duplex(16 * 1024);
        let server_task = tokio::spawn(async move {
            server
                .serve(server_transport)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let client = TestClient.serve(client_transport).await.unwrap();
        assert_eq!(
            client.peer_info().unwrap().instructions.as_deref(),
            Some(SERVER_INSTRUCTIONS)
        );
        assert!(SERVER_INSTRUCTIONS.contains("Use get_playback_status"));
        assert!(SERVER_INSTRUCTIONS.contains("Use cancel_playback"));

        let listed = client.list_tools(None).await.unwrap();
        let names: Vec<_> = listed.tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(
            names,
            [
                "cancel_playback",
                "get_audio_capabilities",
                "get_playback_status",
                "speak_text"
            ]
        );
        assert!(listed.tools.iter().all(|tool| tool.output_schema.is_some()));
        let capability_schema = listed
            .tools
            .iter()
            .find(|tool| tool.name == "get_audio_capabilities")
            .unwrap();
        let capability_annotations = capability_schema.annotations.as_ref().unwrap();
        assert_eq!(capability_annotations.read_only_hint, Some(true));
        assert_eq!(capability_annotations.idempotent_hint, Some(true));
        assert_eq!(capability_annotations.open_world_hint, Some(false));
        let status_schema = listed
            .tools
            .iter()
            .find(|tool| tool.name == "get_playback_status")
            .unwrap();
        let status_annotations = status_schema.annotations.as_ref().unwrap();
        assert_eq!(status_annotations.read_only_hint, Some(true));
        assert_eq!(status_annotations.idempotent_hint, Some(true));
        assert_eq!(status_annotations.open_world_hint, Some(false));
        assert!(status_schema.input_schema["properties"]["playback_id"].is_object());
        let cancel_schema = listed
            .tools
            .iter()
            .find(|tool| tool.name == "cancel_playback")
            .unwrap();
        let cancel_annotations = cancel_schema.annotations.as_ref().unwrap();
        assert_eq!(cancel_annotations.read_only_hint, Some(false));
        assert_eq!(cancel_annotations.destructive_hint, Some(true));
        assert_eq!(cancel_annotations.idempotent_hint, Some(true));
        assert_eq!(cancel_annotations.open_world_hint, Some(false));
        assert!(cancel_schema.input_schema["properties"]["playback_id"].is_object());
        let speak_schema = listed
            .tools
            .iter()
            .find(|tool| tool.name == "speak_text")
            .unwrap();
        assert!(
            speak_schema
                .description
                .as_deref()
                .unwrap()
                .contains("non-idempotent")
        );
        let speak_annotations = speak_schema.annotations.as_ref().unwrap();
        assert_eq!(speak_annotations.read_only_hint, Some(false));
        assert_eq!(speak_annotations.destructive_hint, Some(false));
        assert_eq!(speak_annotations.idempotent_hint, Some(false));
        assert_eq!(speak_annotations.open_world_hint, Some(true));
        assert!(speak_schema.input_schema["properties"]["device"].is_object());
        assert!(speak_schema.input_schema["properties"]["tag"].is_object());
        assert!(
            speak_schema.input_schema["properties"]
                .get("output_target")
                .is_none()
        );
        assert!(
            speak_schema.input_schema["properties"]["concurrency"]["description"]
                .as_str()
                .unwrap()
                .contains("mix plays alongside up to the advertised stream limit")
        );
        assert!(speak_schema.input_schema["properties"]["reach"].is_object());

        let capabilities = client
            .call_tool(CallToolRequestParams::new("get_audio_capabilities"))
            .await
            .unwrap();
        assert_eq!(capabilities.is_error, Some(false));
        assert!(capabilities.structured_content.is_some());
        assert!(!capabilities.content.is_empty());

        let arguments = json!({ "device":"system","text": "  " })
            .as_object()
            .unwrap()
            .clone();
        let rejected = client
            .call_tool(CallToolRequestParams::new("speak_text").with_arguments(arguments))
            .await
            .unwrap();
        assert_eq!(rejected.is_error, Some(true));
        assert_eq!(
            rejected.structured_content.unwrap()["error"]["code"],
            "text_empty"
        );

        let arguments = json!({
            "device":"system","text": "This request must be rejected before playback.",
            "device": "not-approved"
        })
        .as_object()
        .unwrap()
        .clone();
        let rejected = client
            .call_tool(CallToolRequestParams::new("speak_text").with_arguments(arguments))
            .await
            .unwrap();
        assert_eq!(rejected.is_error, Some(true));
        assert_eq!(
            rejected.structured_content.unwrap()["error"]["code"],
            "unknown_device"
        );

        let accepted = client
            .call_tool(
                CallToolRequestParams::new("speak_text").with_arguments(
                    json!({ "device":"system","text": "Status route check." })
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap();
        let playback_id = accepted.structured_content.unwrap()["playback_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let terminal = tokio::time::timeout(crate::test_support::WAIT, async {
            loop {
                let arguments = json!({ "playback_id": playback_id })
                    .as_object()
                    .unwrap()
                    .clone();
                let status = client
                    .call_tool(
                        CallToolRequestParams::new("get_playback_status").with_arguments(arguments),
                    )
                    .await
                    .unwrap()
                    .structured_content
                    .unwrap();
                if status["terminal"] == true {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("MCP playback status route did not become terminal");
        assert_eq!(terminal["status"], "completed");

        let arguments = json!({ "playback_id": playback_id })
            .as_object()
            .unwrap()
            .clone();
        let cancellation = client
            .call_tool(CallToolRequestParams::new("cancel_playback").with_arguments(arguments))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(cancellation["status"], "completed");
        assert_eq!(cancellation["terminal"], true);
        assert_eq!(cancellation["cancelled"], false);

        client.cancel().await.unwrap();
        server_task.await.unwrap();
        control.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn mcp_projects_and_enforces_the_startup_utterance_schema() {
        let directory = tempfile::tempdir().unwrap();
        let source = profile_source(true, false).replace(
            "provider = \"system\"\nmaximum_characters = 300\n\n[tts.provider_options]\nvoice_id = \"\"",
            "provider = \"utterpipe-fake\"\nmaximum_characters = 300\nagent_utterance_options = [\"speed\"]",
        );
        let config =
            parse_config(&source, directory.path(), ConfigOrigin::BuiltInDefaults).unwrap();
        let playback = PlaybackHandle::spawn(16, || Ok(NoopBackend)).unwrap();
        let server = AgentSpeakServer::from_parts(
            config,
            playback,
            Some(utterance_schema()),
            DeviceStreams::default(),
        );
        let control = server.clone();
        let (server_transport, client_transport) = tokio::io::duplex(16 * 1024);
        let server_task = tokio::spawn(async move {
            server
                .serve(server_transport)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let client = TestClient.serve(client_transport).await.unwrap();

        let listed = client.list_tools(None).await.unwrap();
        let speak = listed
            .tools
            .iter()
            .find(|tool| tool.name == "speak_text")
            .unwrap();
        let options = &speak.input_schema["properties"]["utterance_options"];
        assert_eq!(options["additionalProperties"], false);
        assert_eq!(options["properties"]["speed"]["maximum"], 2.0);
        assert!(options["properties"].get("voice").is_none());

        let invalid = json!({
            "device":"system","text":"Too fast.",
            "utterance_options":{"speed":3.0}
        })
        .as_object()
        .unwrap()
        .clone();
        let rejected = client
            .call_tool(CallToolRequestParams::new("speak_text").with_arguments(invalid))
            .await
            .unwrap();
        assert_eq!(rejected.is_error, Some(true));
        assert_eq!(
            rejected.structured_content.unwrap()["error"]["code"],
            "invalid_utterance_options"
        );

        let valid = json!({
            "device":"system","text":"A little faster.",
            "utterance_options":{"speed":1.25}
        })
        .as_object()
        .unwrap()
        .clone();
        let accepted = client
            .call_tool(CallToolRequestParams::new("speak_text").with_arguments(valid))
            .await
            .unwrap();
        assert_eq!(accepted.is_error, Some(false));

        client.cancel().await.unwrap();
        server_task.await.unwrap();
        control.shutdown().await.unwrap();
    }

    /// Uploaded soundboard sounds play on the web page's server even when
    /// the profile lists no sound cues; without the web page, only a
    /// profile with sound cues plays sound files.
    #[test]
    fn the_web_page_plays_uploaded_sounds() {
        let config =
            crate::config::built_in_config(crate::config::BuiltInConfigOverrides::default())
                .unwrap();
        assert!(!super::plays_sound_files(config.profile(), false));
        assert!(super::plays_sound_files(config.profile(), true));
    }
}
