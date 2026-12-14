//! Keyed playback scheduling and device ownership.
//!
//! The scheduling actor owns policy and TTS adapters; one dedicated output
//! service owns Rodio, CPAL devices, mixers, and players for every route in the
//! server. MCP handlers only validate and submit jobs. The public MCP policy
//! remains serialized while the internal multi-stream path is developed and
//! validated.

mod actor;
mod audio;
pub mod stream;
mod tts;

#[cfg(all(test, unix))]
pub(crate) use actor::NotifierProbe;
pub use actor::{
    Acceptance, BackendCompletion, Cancellation, CompletionNotifier, ConcurrencyMode, DEFAULT_LANE,
    Delivery, DeviceLimits, EmergencyStop, LifecycleEvent, Namespace,
    PLAYBACK_STATUS_RETENTION_ITEMS, PlaybackBackend, PlaybackError, PlaybackHandle, PlaybackJob,
    PlaybackSource, PlaybackState, PlaybackStatus, device_limits, set_device_limits,
};
pub use audio::{
    AudioAdapter, AudioFormat, AudioInfo, OutputDevice, OutputTarget, PreparedAudio, RodioAudio,
    list_output_devices, looks_like_audio,
};
pub use tts::{
    EngineVoice, NativeSystemBackend, SystemBackend, SystemTts, SystemVoice, TtsAdapter,
    TtsCapabilities, list_system_voices,
};
