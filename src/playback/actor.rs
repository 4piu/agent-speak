use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    sync::{Arc, Mutex},
    thread,
};

use crossbeam_channel::{Receiver, Sender, TrySendError, select};
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

use super::{OutputTarget, PreparedAudio};

/// Most-recent terminal playback results retained for status inspection.
pub const PLAYBACK_STATUS_RETENTION_ITEMS: usize = 256;

/// Default capacity for internal/test callers that do not supply policy.
/// MCP startup passes the validated profile limit explicitly.
const DEFAULT_INTERNAL_MIX_STREAM_CAPACITY: usize = 2;

/// How a newly accepted item interacts with current playback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConcurrencyMode {
    /// Play immediately when idle, otherwise join the tail of the FIFO.
    Enqueue,
    /// Stop every active item and play this item next, retaining the FIFO.
    Interrupt,
    /// Start beside active playback when a configured stream slot is available.
    Mix,
}

/// The already-validated material that a backend will render.
#[derive(Debug)]
pub enum PlaybackSource {
    Audio(PreparedAudio),
    Speech {
        text: String,
        utterance_options: Map<String, Value>,
        /// The workspace's engine and voice; `None`: the profile file's.
        voice: Option<std::sync::Arc<super::tts::EngineVoice>>,
    },
}

/// A validated request submitted to the single playback actor.
/// One device's own playback (design.md §9), by device name (a lane): a
/// level for everything played there, and limits below the server's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceLimits {
    pub master_volume: f32,
    pub queue_items: Option<usize>,
    pub mix_streams: Option<usize>,
}

static DEVICE_LIMITS: std::sync::RwLock<Option<HashMap<String, DeviceLimits>>> =
    std::sync::RwLock::new(None);

/// Put each device's saved playback in effect; set again when one changes.
pub fn set_device_limits(limits: HashMap<String, DeviceLimits>) {
    *DEVICE_LIMITS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(limits);
}

/// A device's playback as in effect now.
pub fn device_limits(lane: &str) -> Option<DeviceLimits> {
    DEVICE_LIMITS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(|limits| limits.get(lane).copied())
}

#[derive(Debug)]
pub struct PlaybackJob {
    pub id: Uuid,
    pub source: PlaybackSource,
    pub gain: f32,
    pub output_target: OutputTarget,
}

impl PlaybackJob {
    pub fn audio(id: Uuid, source: PreparedAudio, gain: f32) -> Self {
        Self::audio_to(id, source, gain, OutputTarget::SystemDefault)
    }

    pub fn audio_to(
        id: Uuid,
        source: PreparedAudio,
        gain: f32,
        output_target: OutputTarget,
    ) -> Self {
        Self {
            id,
            source: PlaybackSource::Audio(source),
            gain,
            output_target,
        }
    }

    pub fn speech(id: Uuid, text: impl Into<String>, gain: f32) -> Self {
        Self::speech_to(id, text, gain, OutputTarget::SystemDefault)
    }

    pub fn speech_to(
        id: Uuid,
        text: impl Into<String>,
        gain: f32,
        output_target: OutputTarget,
    ) -> Self {
        Self::speech_with_options_to(id, text, Map::new(), gain, output_target)
    }

    pub fn speech_with_options_to(
        id: Uuid,
        text: impl Into<String>,
        utterance_options: Map<String, Value>,
        gain: f32,
        output_target: OutputTarget,
    ) -> Self {
        Self {
            id,
            source: PlaybackSource::Speech {
                text: text.into(),
                utterance_options,
                voice: None,
            },
            gain,
            output_target,
        }
    }

    /// Speech with a workspace's engine and voice (design.md §9).
    pub fn speech_with_voice_to(
        id: Uuid,
        text: impl Into<String>,
        voice: std::sync::Arc<super::tts::EngineVoice>,
        gain: f32,
        output_target: OutputTarget,
    ) -> Self {
        Self {
            id,
            source: PlaybackSource::Speech {
                text: text.into(),
                utterance_options: Map::new(),
                voice: Some(voice),
            },
            gain,
            output_target,
        }
    }
}

/// A successful actor acceptance. It does not claim completion or audibility.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Acceptance {
    pub playback_id: Uuid,
}

/// Result of asking the actor to cancel one accepted playback ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cancellation {
    pub playback_id: Uuid,
    pub state: PlaybackState,
    pub cancelled: bool,
}

/// Result of stopping every active or queued item owned by this actor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmergencyStop {
    pub interrupted_items: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackState {
    Accepted,
    Playing,
    Completed,
    Interrupted,
    Failed,
}

impl PlaybackState {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Interrupted | Self::Failed)
    }
}

/// Current or retained terminal state for one actor-accepted playback ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackStatus {
    pub playback_id: Uuid,
    pub state: PlaybackState,
}

/// Best-effort internal lifecycle feed for diagnostics and future history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LifecycleEvent {
    pub playback_id: Uuid,
    pub state: PlaybackState,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum PlaybackError {
    #[error("the playback queue is full")]
    QueueFull,
    #[error("the playback actor command channel is busy")]
    ActorBusy,
    #[error("the playback actor is not available")]
    ActorClosed,
    #[error("playback backend error: {0}")]
    Backend(String),
    #[error("output target is unavailable: {0}")]
    OutputUnavailable(String),
    #[error("audio file could not be opened: {0}")]
    OpenFile(String),
    #[error("audio source is not a regular file")]
    NotRegularFile,
    #[error("audio format is not supported")]
    UnsupportedAudio,
    #[error("audio duration could not be determined")]
    DurationUnknown,
    #[error("audio duration exceeds the built-in maximum")]
    AudioTooLong,
}

/// Terminal information supplied by a backend after a successful start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BackendCompletion {
    Completed,
    Failed(String),
}

/// A one-shot completion token handed to the active backend.
///
/// Sending runs on a backend callback/watcher thread, never an MCP or Tokio
/// worker thread. Completions use a separate channel so an inline stop callback
/// cannot deadlock behind the bounded command mailbox.
pub struct CompletionNotifier {
    playback_id: Uuid,
    tx: Option<Sender<CompletionMessage>>,
}

impl fmt::Debug for CompletionNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompletionNotifier")
            .field("playback_id", &self.playback_id)
            .finish_non_exhaustive()
    }
}

impl CompletionNotifier {
    pub fn playback_id(&self) -> Uuid {
        self.playback_id
    }

    pub fn complete(self) {
        self.send(BackendCompletion::Completed);
    }

    pub fn fail(self, error: impl Into<String>) {
        self.send(BackendCompletion::Failed(error.into()));
    }

    /// Retire this callback without manufacturing another terminal event.
    /// Backends use this only after establishing a synchronous terminal path.
    pub(crate) fn discard(mut self) {
        self.tx.take();
    }

    fn send(mut self, completion: BackendCompletion) {
        let Some(tx) = self.tx.take() else {
            return;
        };
        let _ = tx.send(CompletionMessage {
            playback_id: self.playback_id,
            completion,
        });
    }
}

impl Drop for CompletionNotifier {
    fn drop(&mut self) {
        let Some(tx) = self.tx.take() else {
            return;
        };
        let _ = tx.send(CompletionMessage {
            playback_id: self.playback_id,
            completion: BackendCompletion::Failed(
                "playback backend dropped its completion callback".into(),
            ),
        });
    }
}

/// Narrow seam around the platform-specific playback implementation.
///
/// The backend is constructed and retained on the actor thread, so this trait
/// intentionally does not require `Send`.
pub trait PlaybackBackend: 'static {
    fn start(
        &mut self,
        job: PlaybackJob,
        completion: CompletionNotifier,
    ) -> Result<(), PlaybackError>;

    /// Return only once this active output has been asked to stop.
    fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError>;

    /// Release per-item backend state after a terminal callback.
    fn finished(&mut self, _playback_id: Uuid) {}

    /// Stop the installed engine `engine`'s processes (only those started
    /// with `voice`, if given): it is being removed.
    fn stop_engine(&mut self, _engine: &str, _voice: Option<&str>) {}

    fn shutdown(&mut self) -> Result<(), PlaybackError> {
        Ok(())
    }
}

enum ActorMessage {
    Submit {
        playback_id: Uuid,
        namespace: Namespace,
        deliveries: Vec<Delivery>,
        mode: ConcurrencyMode,
        response: oneshot::Sender<Result<Acceptance, PlaybackError>>,
    },
    GetStatus {
        playback_id: Uuid,
        scope: Option<Namespace>,
        response: oneshot::Sender<Option<PlaybackStatus>>,
    },
    Cancel {
        playback_id: Uuid,
        scope: Option<Namespace>,
        response: oneshot::Sender<Result<Option<Cancellation>, PlaybackError>>,
    },
    GetSnapshot {
        response: oneshot::Sender<Vec<PlaybackStatus>>,
    },
    EmergencyStop {
        scope: Option<Namespace>,
        response: oneshot::Sender<Result<EmergencyStop, PlaybackError>>,
    },
    StopEngine {
        engine: String,
        voice: Option<String>,
        response: oneshot::Sender<()>,
    },
    Shutdown {
        response: oneshot::Sender<Result<(), PlaybackError>>,
    },
}

struct CompletionMessage {
    playback_id: Uuid,
    completion: BackendCompletion,
}

/// Tests: what a backend did with a notifier made by [`CompletionNotifier::for_test`].
/// Only the UtterPipe runtime's tests use it, and those run on Unix.
#[cfg(all(test, unix))]
pub(crate) struct NotifierProbe(Receiver<CompletionMessage>);

#[cfg(all(test, unix))]
impl NotifierProbe {
    /// The terminal event sent, if any (`None` also after `discard`).
    pub(crate) fn outcome(&self) -> Option<BackendCompletion> {
        self.0.try_recv().ok().map(|message| message.completion)
    }
}

#[cfg(all(test, unix))]
impl CompletionNotifier {
    pub(crate) fn for_test(playback_id: Uuid) -> (Self, NotifierProbe) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (
            Self {
                playback_id,
                tx: Some(tx),
            },
            NotifierProbe(rx),
        )
    }
}

struct HandleInner {
    tx: Sender<ActorMessage>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
    events: broadcast::Sender<LifecycleEvent>,
}

impl Drop for HandleInner {
    fn drop(&mut self) {
        let (response, _ignored) = oneshot::channel();
        let _ = self.tx.try_send(ActorMessage::Shutdown { response });
    }
}

/// Cloneable async handle to a dedicated playback actor thread.
#[derive(Clone)]
pub struct PlaybackHandle {
    inner: Arc<HandleInner>,
}

impl PlaybackHandle {
    /// Start a playback actor and initialize its backend on that actor's thread.
    pub fn spawn<F, B>(
        maximum_queue_items: usize,
        backend_factory: F,
    ) -> Result<Self, PlaybackError>
    where
        F: FnOnce() -> Result<B, PlaybackError> + Send + 'static,
        B: PlaybackBackend,
    {
        Self::spawn_with_active_capacity(
            maximum_queue_items,
            DEFAULT_INTERNAL_MIX_STREAM_CAPACITY,
            backend_factory,
        )
    }

    pub(crate) fn spawn_with_active_capacity<F, B>(
        maximum_queue_items: usize,
        maximum_active_items: usize,
        backend_factory: F,
    ) -> Result<Self, PlaybackError>
    where
        F: FnOnce() -> Result<B, PlaybackError> + Send + 'static,
        B: PlaybackBackend,
    {
        Self::spawn_with_metadata_and_active_capacity(
            maximum_queue_items,
            maximum_active_items,
            move || backend_factory().map(|backend| (backend, ())),
        )
        .map(|(handle, ())| handle)
    }

    /// Start an actor while returning immutable metadata produced alongside
    /// its backend initialization.
    pub fn spawn_with_metadata<F, B, M>(
        maximum_queue_items: usize,
        backend_factory: F,
    ) -> Result<(Self, M), PlaybackError>
    where
        F: FnOnce() -> Result<(B, M), PlaybackError> + Send + 'static,
        B: PlaybackBackend,
        M: Send + 'static,
    {
        Self::spawn_with_metadata_and_active_capacity(
            maximum_queue_items,
            DEFAULT_INTERNAL_MIX_STREAM_CAPACITY,
            backend_factory,
        )
    }

    pub(crate) fn spawn_with_metadata_and_active_capacity<F, B, M>(
        maximum_queue_items: usize,
        maximum_active_items: usize,
        backend_factory: F,
    ) -> Result<(Self, M), PlaybackError>
    where
        F: FnOnce() -> Result<(B, M), PlaybackError> + Send + 'static,
        B: PlaybackBackend,
        M: Send + 'static,
    {
        if maximum_active_items == 0 {
            return Err(PlaybackError::Backend(
                "playback active-stream capacity must be positive".into(),
            ));
        }
        // Queue commands, completions, and shutdown all share one bounded and
        // therefore globally ordered mailbox. Completion and control headroom
        // is deliberately separate from the user-visible pending FIFO bound.
        let mailbox_capacity = maximum_queue_items.saturating_add(4).max(4);
        let (tx, rx) = crossbeam_channel::bounded(mailbox_capacity);
        let (completion_tx, completion_rx) = crossbeam_channel::unbounded();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let (events, _) = broadcast::channel(mailbox_capacity.saturating_mul(4).max(16));
        let actor_events = events.clone();

        let join = thread::Builder::new()
            .name("agent-speak-playback".into())
            .spawn(move || match backend_factory() {
                Ok((backend, metadata)) => {
                    let _ = ready_tx.send(Ok(metadata));
                    Actor::new(
                        backend,
                        maximum_queue_items,
                        maximum_active_items,
                        completion_tx,
                        actor_events,
                    )
                    .run(rx, completion_rx);
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            })
            .map_err(|error| PlaybackError::Backend(error.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(metadata)) => Ok((
                Self {
                    inner: Arc::new(HandleInner {
                        tx,
                        join: Mutex::new(Some(join)),
                        events,
                    }),
                },
                metadata,
            )),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err(PlaybackError::ActorClosed)
            }
        }
    }

    /// Submit a validated job on the default lane, as a local item, and
    /// wait only for actor acceptance.
    pub async fn submit(
        &self,
        job: PlaybackJob,
        mode: ConcurrencyMode,
    ) -> Result<Acceptance, PlaybackError> {
        let playback_id = job.id;
        self.submit_to(
            playback_id,
            Namespace::Local,
            vec![Delivery {
                lane: DEFAULT_LANE.to_owned(),
                job,
            }],
            mode,
        )
        .await
    }

    /// Submit one item for one or more devices (lanes). The agent sees one
    /// item: playing when the first device starts it, terminal when every
    /// device is done. A full queue on any device refuses the whole item.
    pub async fn submit_to(
        &self,
        playback_id: Uuid,
        namespace: Namespace,
        deliveries: Vec<Delivery>,
        mode: ConcurrencyMode,
    ) -> Result<Acceptance, PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::Submit {
                playback_id,
                namespace,
                deliveries,
                mode,
                response,
            })
            .map_err(map_try_send_error)?;
        response_rx.await.map_err(|_| PlaybackError::ActorClosed)?
    }

    /// Subscribe to best-effort lifecycle records. Slow receivers may lag.
    pub fn subscribe(&self) -> broadcast::Receiver<LifecycleEvent> {
        self.inner.events.subscribe()
    }

    /// Return the current or retained terminal state for an accepted ID.
    pub async fn status(&self, playback_id: Uuid) -> Result<Option<PlaybackStatus>, PlaybackError> {
        self.status_in(playback_id, None).await
    }

    /// As [`Self::status`], but an item of another namespace is unknown.
    pub async fn status_in(
        &self,
        playback_id: Uuid,
        scope: Option<Namespace>,
    ) -> Result<Option<PlaybackStatus>, PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::GetStatus {
                playback_id,
                scope,
                response,
            })
            .map_err(map_try_send_error)?;
        response_rx.await.map_err(|_| PlaybackError::ActorClosed)
    }

    /// Stop an item on every device, or remove it from every queue.
    /// Stop an installed engine's processes before it (or, with `voice`,
    /// that voice) is removed. Speech it was making fails.
    pub async fn stop_engine(
        &self,
        engine: &str,
        voice: Option<&str>,
    ) -> Result<(), PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::StopEngine {
                engine: engine.to_owned(),
                voice: voice.map(str::to_owned),
                response,
            })
            .map_err(map_try_send_error)?;
        response_rx.await.map_err(|_| PlaybackError::ActorClosed)
    }

    pub async fn cancel(&self, playback_id: Uuid) -> Result<Option<Cancellation>, PlaybackError> {
        self.cancel_in(playback_id, None).await
    }

    /// As [`Self::cancel`], but an item of another namespace is unknown.
    pub async fn cancel_in(
        &self,
        playback_id: Uuid,
        scope: Option<Namespace>,
    ) -> Result<Option<Cancellation>, PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::Cancel {
                playback_id,
                scope,
                response,
            })
            .map_err(map_try_send_error)?;
        response_rx.await.map_err(|_| PlaybackError::ActorClosed)?
    }

    /// Return every in-flight and retained terminal status, newest first.
    pub async fn snapshot(&self) -> Result<Vec<PlaybackStatus>, PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::GetSnapshot { response })
            .map_err(map_try_send_error)?;
        response_rx.await.map_err(|_| PlaybackError::ActorClosed)
    }

    /// Stop active playback and discard every queued item, on every device.
    pub async fn emergency_stop(&self) -> Result<EmergencyStop, PlaybackError> {
        self.emergency_stop_in(None).await
    }

    /// Stop one namespace's items (`None`: everything); others keep playing.
    pub async fn emergency_stop_in(
        &self,
        scope: Option<Namespace>,
    ) -> Result<EmergencyStop, PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::EmergencyStop { scope, response })
            .map_err(map_try_send_error)?;
        response_rx.await.map_err(|_| PlaybackError::ActorClosed)?
    }

    /// Stop active playback, discard pending jobs, and release backend state.
    pub async fn shutdown(&self) -> Result<(), PlaybackError> {
        let (response, response_rx) = oneshot::channel();
        self.inner
            .tx
            .try_send(ActorMessage::Shutdown { response })
            .map_err(map_try_send_error)?;
        let result = response_rx.await.map_err(|_| PlaybackError::ActorClosed)?;

        if let Some(join) = self
            .inner
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = join.join();
        }
        result
    }
}

fn map_try_send_error(error: TrySendError<ActorMessage>) -> PlaybackError {
    match error {
        TrySendError::Full(_) => PlaybackError::ActorBusy,
        TrySendError::Disconnected(_) => PlaybackError::ActorClosed,
    }
}

/// Who an item belongs to. Scoped status, cancellation and stop calls see
/// only their own namespace (security-model.md §7).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Namespace {
    /// stdio, the desktop HTTP transport, and the local control channel.
    Local,
    /// A web-mode workspace, by its store ID.
    Workspace(i64),
}

/// The lane used by callers that don't address a device.
pub const DEFAULT_LANE: &str = "";

/// One device's share of an item: the lane (device) it plays on and the
/// job to run there. The actor assigns the job's ID.
#[derive(Debug)]
pub struct Delivery {
    pub lane: String,
    pub job: PlaybackJob,
}

struct Pending {
    entry: Uuid,
    job: PlaybackJob,
    mode: ConcurrencyMode,
}

/// One device's queue: its own active set and FIFO, so devices don't wait
/// for each other (design.md §5).
#[derive(Default)]
struct Lane {
    active: HashSet<Uuid>,
    pending: VecDeque<Pending>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EntryState {
    Queued,
    Active,
    Done(PlaybackState, Option<String>),
}

struct Entry {
    item: Uuid,
    lane: String,
    state: EntryState,
}

/// What an agent sees: one item, however many devices it plays on.
struct Item {
    namespace: Namespace,
    entries: Vec<Uuid>,
    cancelled: bool,
}

enum Started {
    Active,
    Queued,
    Failed(PlaybackError),
}

struct Actor<B> {
    backend: B,
    maximum_queue_items: usize,
    maximum_active_items: usize,
    completion_tx: Sender<CompletionMessage>,
    events: broadcast::Sender<LifecycleEvent>,
    lanes: HashMap<String, Lane>,
    entries: HashMap<Uuid, Entry>,
    items: HashMap<Uuid, Item>,
    statuses: HashMap<Uuid, PlaybackStatus>,
    terminal_statuses: VecDeque<Uuid>,
    status_order: VecDeque<Uuid>,
    unhealthy: bool,
}

impl<B: PlaybackBackend> Actor<B> {
    fn new(
        backend: B,
        maximum_queue_items: usize,
        maximum_active_items: usize,
        completion_tx: Sender<CompletionMessage>,
        events: broadcast::Sender<LifecycleEvent>,
    ) -> Self {
        Self {
            backend,
            maximum_queue_items,
            maximum_active_items,
            completion_tx,
            events,
            lanes: HashMap::new(),
            entries: HashMap::new(),
            items: HashMap::new(),
            statuses: HashMap::new(),
            terminal_statuses: VecDeque::new(),
            status_order: VecDeque::new(),
            unhealthy: false,
        }
    }

    fn run(mut self, rx: Receiver<ActorMessage>, completions: Receiver<CompletionMessage>) {
        let mut shutdown_requested = false;
        loop {
            select! {
                recv(rx) -> message => match message {
                    Ok(ActorMessage::Submit { playback_id, namespace, deliveries, mode, response }) => {
                        let _ = response.send(self.submit(playback_id, namespace, deliveries, mode));
                    }
                    Ok(ActorMessage::GetStatus { playback_id, scope, response }) => {
                        let visible = self.visible(playback_id, scope);
                        let _ = response.send(
                            visible.then(|| self.statuses.get(&playback_id).copied()).flatten(),
                        );
                    }
                    Ok(ActorMessage::Cancel { playback_id, scope, response }) => {
                        let _ = response.send(self.cancel(playback_id, scope));
                    }
                    Ok(ActorMessage::GetSnapshot { response }) => {
                        let statuses = self
                            .status_order
                            .iter()
                            .rev()
                            .filter_map(|playback_id| self.statuses.get(playback_id).copied())
                            .collect();
                        let _ = response.send(statuses);
                    }
                    Ok(ActorMessage::EmergencyStop { scope, response }) => {
                        let _ = response.send(self.emergency_stop(scope));
                    }
                    Ok(ActorMessage::StopEngine { engine, voice, response }) => {
                        self.backend.stop_engine(&engine, voice.as_deref());
                        let _ = response.send(());
                    }
                    Ok(ActorMessage::Shutdown { response }) => {
                        let result = self.do_shutdown();
                        let _ = response.send(result);
                        shutdown_requested = true;
                        break;
                    }
                    Err(_) => break,
                },
                recv(completions) -> completion => if let Ok(completion) = completion {
                    self.finish(completion.playback_id, completion.completion);
                }
            }
        }
        if !shutdown_requested {
            let _ = self.do_shutdown();
        }
    }

    /// Whether a caller in `scope` (`None`: the whole server) may see an item.
    fn visible(&self, playback_id: Uuid, scope: Option<Namespace>) -> bool {
        match (scope, self.items.get(&playback_id)) {
            (None, _) => true,
            (Some(scope), Some(item)) => item.namespace == scope,
            (Some(_), None) => false,
        }
    }

    fn submit(
        &mut self,
        playback_id: Uuid,
        namespace: Namespace,
        deliveries: Vec<Delivery>,
        mode: ConcurrencyMode,
    ) -> Result<Acceptance, PlaybackError> {
        if self.unhealthy {
            return Err(PlaybackError::Backend(
                "playback backend is unhealthy after a failed stop".into(),
            ));
        }
        if deliveries.is_empty() {
            return Err(PlaybackError::Backend("no device to play on".into()));
        }
        if self.items.contains_key(&playback_id) || self.statuses.contains_key(&playback_id) {
            return Err(PlaybackError::Backend("duplicate playback ID".into()));
        }
        // All or nothing: a full queue on any device refuses the whole item.
        for delivery in &deliveries {
            if self.would_queue(&delivery.lane, mode)
                && self
                    .lanes
                    .get(&delivery.lane)
                    .is_some_and(|lane| lane.pending.len() >= self.queue_items(&delivery.lane))
            {
                return Err(PlaybackError::QueueFull);
            }
        }

        if mode == ConcurrencyMode::Interrupt {
            for delivery in &deliveries {
                self.interrupt_lane(&delivery.lane)?;
            }
        }
        let mut entries = Vec::with_capacity(deliveries.len());
        let mut outcomes = Vec::with_capacity(deliveries.len());
        for (index, Delivery { lane, mut job }) in deliveries.into_iter().enumerate() {
            // A single-device item keeps its playback ID all the way to the
            // backend; extra devices get their own entry IDs.
            let entry = if index == 0 {
                playback_id
            } else {
                Uuid::new_v4()
            };
            job.id = entry;
            let outcome = if self.would_queue(&lane, mode) {
                self.lanes
                    .entry(lane.clone())
                    .or_default()
                    .pending
                    .push_back(Pending { entry, job, mode });
                Started::Queued
            } else {
                match self.start_entry(entry, job, &lane) {
                    Ok(()) => Started::Active,
                    Err(error) => Started::Failed(error),
                }
            };
            entries.push((entry, lane));
            outcomes.push(outcome);
        }

        if outcomes
            .iter()
            .all(|outcome| matches!(outcome, Started::Failed(_)))
        {
            // Nothing was accepted anywhere: report the first failure and let
            // any interrupted lane carry on with its queue.
            let lanes: Vec<_> = entries.iter().map(|(_, lane)| lane.clone()).collect();
            for lane in lanes {
                self.advance_lane(&lane);
            }
            return Err(match outcomes.into_iter().next() {
                Some(Started::Failed(error)) => error,
                _ => unreachable!("checked above"),
            });
        }

        self.items.insert(
            playback_id,
            Item {
                namespace,
                entries: entries.iter().map(|(entry, _)| *entry).collect(),
                cancelled: false,
            },
        );
        let mut failed_lanes = Vec::new();
        for ((entry, lane), outcome) in entries.into_iter().zip(outcomes) {
            if matches!(outcome, Started::Failed(_)) {
                failed_lanes.push(lane.clone());
            }
            let state = match outcome {
                Started::Active => EntryState::Active,
                Started::Queued => EntryState::Queued,
                Started::Failed(error) => {
                    EntryState::Done(PlaybackState::Failed, Some(error.to_string()))
                }
            };
            self.entries.insert(
                entry,
                Entry {
                    item: playback_id,
                    lane,
                    state,
                },
            );
        }
        self.emit(playback_id, PlaybackState::Accepted, None);
        self.update_item(playback_id);
        for lane in failed_lanes {
            self.advance_lane(&lane);
        }
        Ok(Acceptance { playback_id })
    }

    /// Whether an item in `mode` must wait on this lane.
    fn would_queue(&self, lane_name: &str, mode: ConcurrencyMode) -> bool {
        let Some(lane) = self.lanes.get(lane_name) else {
            return false;
        };
        match mode {
            ConcurrencyMode::Enqueue => !lane.active.is_empty(),
            // Interrupt stops the lane first, so it never waits.
            ConcurrencyMode::Interrupt => false,
            ConcurrencyMode::Mix => {
                lane.active.len() >= self.mix_streams(lane_name) || !lane.pending.is_empty()
            }
        }
    }

    /// Stop everything playing on one lane, keeping its FIFO.
    fn interrupt_lane(&mut self, lane: &str) -> Result<(), PlaybackError> {
        let active: Vec<_> = self
            .lanes
            .get(lane)
            .map(|lane| lane.active.iter().copied().collect())
            .unwrap_or_default();
        let mut stop_error = None;
        for entry in active {
            if let Err(error) = self.backend.stop(entry) {
                stop_error.get_or_insert(error);
            } else {
                self.end_entry(entry, PlaybackState::Interrupted, None);
            }
        }
        match stop_error {
            // Starting anything else could overlap output whose stop was
            // never confirmed. Keep every FIFO paused until restart.
            Some(error) => {
                self.unhealthy = true;
                Err(error)
            }
            None => Ok(()),
        }
    }

    fn start_entry(
        &mut self,
        entry: Uuid,
        job: PlaybackJob,
        lane: &str,
    ) -> Result<(), PlaybackError> {
        let completion = CompletionNotifier {
            playback_id: entry,
            tx: Some(self.completion_tx.clone()),
        };
        self.backend.start(job, completion)?;
        self.lanes
            .entry(lane.to_owned())
            .or_default()
            .active
            .insert(entry);
        Ok(())
    }

    /// Mark an entry finished, take it off its lane, and update its item.
    fn end_entry(&mut self, entry: Uuid, state: PlaybackState, error: Option<String>) {
        let Some(record) = self.entries.get_mut(&entry) else {
            return;
        };
        record.state = EntryState::Done(state, error);
        let (item, lane) = (record.item, record.lane.clone());
        if let Some(lane) = self.lanes.get_mut(&lane) {
            lane.active.remove(&entry);
            lane.pending.retain(|pending| pending.entry != entry);
        }
        self.update_item(item);
    }

    /// Derive an item's state from its entries: playing once any device
    /// plays it; terminal once every device is done. Completed if any
    /// device finished it, unless it was cancelled.
    fn update_item(&mut self, playback_id: Uuid) {
        let Some(item) = self.items.get(&playback_id) else {
            return;
        };
        let states: Vec<EntryState> = item
            .entries
            .iter()
            .filter_map(|entry| self.entries.get(entry).map(|entry| entry.state.clone()))
            .collect();
        let current = self.statuses.get(&playback_id).map(|status| status.state);
        if current.is_some_and(PlaybackState::is_terminal) {
            return;
        }
        let all_done = states
            .iter()
            .all(|state| matches!(state, EntryState::Done(..)));
        if all_done {
            let done = |wanted: PlaybackState| {
                states
                    .iter()
                    .any(|state| matches!(state, EntryState::Done(state, _) if *state == wanted))
            };
            let (state, error) = if item.cancelled {
                (PlaybackState::Interrupted, None)
            } else if done(PlaybackState::Completed) {
                (PlaybackState::Completed, None)
            } else if done(PlaybackState::Interrupted) {
                (PlaybackState::Interrupted, None)
            } else {
                let error = states.iter().find_map(|state| match state {
                    EntryState::Done(_, error) => error.clone(),
                    _ => None,
                });
                (PlaybackState::Failed, error)
            };
            let entries = item.entries.clone();
            for entry in entries {
                self.entries.remove(&entry);
            }
            self.emit(playback_id, state, error);
        } else if current == Some(PlaybackState::Accepted) && states.contains(&EntryState::Active) {
            self.emit(playback_id, PlaybackState::Playing, None);
        }
    }

    fn cancel(
        &mut self,
        playback_id: Uuid,
        scope: Option<Namespace>,
    ) -> Result<Option<Cancellation>, PlaybackError> {
        if !self.visible(playback_id, scope) {
            return Ok(None);
        }
        let Some(status) = self.statuses.get(&playback_id).copied() else {
            return Ok(None);
        };
        if status.state.is_terminal() {
            return Ok(Some(Cancellation {
                playback_id,
                state: status.state,
                cancelled: false,
            }));
        }
        let Some(item) = self.items.get_mut(&playback_id) else {
            return Err(PlaybackError::Backend(
                "playback status is inconsistent with actor state".into(),
            ));
        };
        item.cancelled = true;
        let entries = item.entries.clone();
        let lanes = match self.stop_entries(&entries) {
            Ok(lanes) => lanes,
            Err(error) => {
                // The stop wasn't confirmed: the item still plays.
                if let Some(item) = self.items.get_mut(&playback_id) {
                    item.cancelled = false;
                }
                return Err(error);
            }
        };
        if !self.unhealthy {
            for lane in lanes {
                self.advance_lane(&lane);
            }
        }
        Ok(Some(Cancellation {
            playback_id,
            state: PlaybackState::Interrupted,
            cancelled: true,
        }))
    }

    /// Stop or dequeue entries; returns the lanes they were on.
    fn stop_entries(&mut self, entries: &[Uuid]) -> Result<Vec<String>, PlaybackError> {
        let mut lanes = Vec::new();
        for entry in entries {
            let Some(record) = self.entries.get(entry) else {
                continue;
            };
            let lane = record.lane.clone();
            match record.state {
                EntryState::Active => {
                    if let Err(error) = self.backend.stop(*entry) {
                        self.unhealthy = true;
                        return Err(error);
                    }
                }
                EntryState::Queued => {}
                EntryState::Done(..) => continue,
            }
            self.end_entry(*entry, PlaybackState::Interrupted, None);
            if !lanes.contains(&lane) {
                lanes.push(lane);
            }
        }
        Ok(lanes)
    }

    /// Stop every live item in `scope` (`None`: everything): queued items
    /// first, then playing ones.
    fn emergency_stop(&mut self, scope: Option<Namespace>) -> Result<EmergencyStop, PlaybackError> {
        let live: Vec<Uuid> = self
            .status_order
            .iter()
            .copied()
            .filter(|playback_id| {
                self.visible(*playback_id, scope)
                    && self
                        .statuses
                        .get(playback_id)
                        .is_some_and(|status| !status.state.is_terminal())
            })
            .collect();
        let (mut queued, mut playing) = (Vec::new(), Vec::new());
        for playback_id in live {
            let active = self.items.get(&playback_id).is_some_and(|item| {
                item.entries.iter().any(|entry| {
                    self.entries
                        .get(entry)
                        .is_some_and(|entry| entry.state == EntryState::Active)
                })
            });
            if active {
                playing.push(playback_id)
            } else {
                queued.push(playback_id)
            }
        }
        let mut interrupted_items = 0;
        let mut lanes = Vec::new();
        for playback_id in queued.into_iter().chain(playing) {
            let Some(item) = self.items.get_mut(&playback_id) else {
                continue;
            };
            item.cancelled = true;
            let entries = item.entries.clone();
            let stopped = match self.stop_entries(&entries) {
                Ok(stopped) => stopped,
                Err(error) => {
                    if let Some(item) = self.items.get_mut(&playback_id) {
                        item.cancelled = false;
                    }
                    return Err(error);
                }
            };
            for lane in stopped {
                if !lanes.contains(&lane) {
                    lanes.push(lane);
                }
            }
            interrupted_items += 1;
        }
        // A scoped stop leaves other workspaces' queues running.
        if scope.is_some() && !self.unhealthy {
            for lane in lanes {
                self.advance_lane(&lane);
            }
        }
        Ok(EmergencyStop { interrupted_items })
    }

    fn finish(&mut self, entry: Uuid, completion: BackendCompletion) {
        let Some(lane) = self
            .entries
            .get(&entry)
            .filter(|record| record.state == EntryState::Active)
            .map(|record| record.lane.clone())
        else {
            // A completion that races with a confirmed interrupt belongs to the
            // old item and must not advance the replacement.
            return;
        };
        self.backend.finished(entry);
        match completion {
            BackendCompletion::Completed => self.end_entry(entry, PlaybackState::Completed, None),
            BackendCompletion::Failed(error) => {
                self.end_entry(entry, PlaybackState::Failed, Some(error))
            }
        }
        if !self.unhealthy {
            self.advance_lane(&lane);
        }
    }

    /// This device's queue length: its own, up to the server's.
    fn queue_items(&self, lane: &str) -> usize {
        device_limits(lane)
            .and_then(|limits| limits.queue_items)
            .map_or(self.maximum_queue_items, |items| {
                items.min(self.maximum_queue_items).max(1)
            })
    }

    /// Sounds at once on this device: its own, up to the server's.
    fn mix_streams(&self, lane: &str) -> usize {
        device_limits(lane)
            .and_then(|limits| limits.mix_streams)
            .map_or(self.maximum_active_items, |streams| {
                streams.min(self.maximum_active_items).max(1)
            })
    }

    fn advance_lane(&mut self, lane_name: &str) {
        let mix_streams = self.mix_streams(lane_name);
        loop {
            let Some(lane) = self.lanes.get_mut(lane_name) else {
                return;
            };
            let Some(next) = lane.pending.front() else {
                return;
            };
            let can_start = lane.active.is_empty()
                || (next.mode == ConcurrencyMode::Mix && lane.active.len() < mix_streams);
            if !can_start {
                return;
            }
            let Pending { entry, job, mode } = lane.pending.pop_front().expect("front checked");
            let started = match self.start_entry(entry, job, lane_name) {
                Ok(()) => {
                    if let Some(record) = self.entries.get_mut(&entry) {
                        record.state = EntryState::Active;
                        let item = record.item;
                        self.update_item(item);
                    }
                    true
                }
                Err(error) => {
                    self.end_entry(entry, PlaybackState::Failed, Some(error.to_string()));
                    false
                }
            };
            if started && mode != ConcurrencyMode::Mix {
                return;
            }
        }
    }

    fn do_shutdown(&mut self) -> Result<(), PlaybackError> {
        let mut first_error = None;
        let live: Vec<Uuid> = self.items.keys().copied().collect();
        for playback_id in live {
            let Some(item) = self.items.get_mut(&playback_id) else {
                continue;
            };
            item.cancelled = true;
            for entry in item.entries.clone() {
                let state = self.entries.get(&entry).map(|record| record.state.clone());
                match state {
                    Some(EntryState::Active) => {
                        if let Err(error) = self.backend.stop(entry)
                            && first_error.is_none()
                        {
                            first_error = Some(error);
                        }
                    }
                    Some(EntryState::Queued) => {}
                    _ => continue,
                }
                self.end_entry(entry, PlaybackState::Interrupted, None);
            }
        }
        if let Err(error) = self.backend.shutdown()
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn emit(&mut self, playback_id: Uuid, state: PlaybackState, error: Option<String>) {
        if !self.statuses.contains_key(&playback_id) {
            self.status_order.push_back(playback_id);
        }
        let was_terminal = self
            .statuses
            .get(&playback_id)
            .is_some_and(|status| status.state.is_terminal());
        self.statuses
            .insert(playback_id, PlaybackStatus { playback_id, state });
        if state.is_terminal() && !was_terminal {
            self.terminal_statuses.push_back(playback_id);
            while self.terminal_statuses.len() > PLAYBACK_STATUS_RETENTION_ITEMS {
                if let Some(expired) = self.terminal_statuses.pop_front() {
                    self.statuses.remove(&expired);
                    self.items.remove(&expired);
                    self.status_order
                        .retain(|playback_id| *playback_id != expired);
                }
            }
        }
        let _ = self.events.send(LifecycleEvent {
            playback_id,
            state,
            error,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{HashMap, HashSet},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use tokio::sync::Barrier;

    use super::*;

    #[derive(Default)]
    struct FakeState {
        started: Vec<Uuid>,
        stopped: Vec<Uuid>,
        active: Option<Uuid>,
        completions: HashMap<Uuid, CompletionNotifier>,
        fail_on_start: HashSet<Uuid>,
        fail_stop: bool,
        shutdowns: usize,
    }

    #[derive(Clone, Default)]
    struct FakeControl(Arc<Mutex<FakeState>>);

    impl FakeControl {
        fn take_completion(&self, id: Uuid) -> CompletionNotifier {
            self.0
                .lock()
                .unwrap()
                .completions
                .remove(&id)
                .expect("missing completion")
        }

        fn complete(&self, id: Uuid) {
            self.take_completion(id).complete();
        }

        fn fail(&self, id: Uuid) {
            let completion = self
                .0
                .lock()
                .unwrap()
                .completions
                .remove(&id)
                .expect("missing completion");
            completion.fail("simulated device loss");
        }

        fn lose_callback(&self, id: Uuid) {
            let completion = self
                .0
                .lock()
                .unwrap()
                .completions
                .remove(&id)
                .expect("missing completion");
            drop(completion);
        }

        fn started(&self) -> Vec<Uuid> {
            self.0.lock().unwrap().started.clone()
        }

        async fn wait_started(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.started().len() < count {
                assert!(Instant::now() < deadline, "playback actor timed out");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    }

    struct FakeBackend(FakeControl);

    impl PlaybackBackend for FakeBackend {
        fn start(
            &mut self,
            job: PlaybackJob,
            completion: CompletionNotifier,
        ) -> Result<(), PlaybackError> {
            let mut state = self.0.0.lock().unwrap();
            if state.fail_on_start.remove(&job.id) {
                return Err(PlaybackError::Backend("simulated start failure".into()));
            }
            assert!(state.active.is_none(), "fake backend observed overlap");
            state.active = Some(job.id);
            state.started.push(job.id);
            state.completions.insert(job.id, completion);
            Ok(())
        }

        fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError> {
            let mut state = self.0.0.lock().unwrap();
            if state.fail_stop {
                return Err(PlaybackError::Backend("simulated stop failure".into()));
            }
            if state.active == Some(playback_id) {
                state.active = None;
                state.stopped.push(playback_id);
                if let Some(completion) = state.completions.remove(&playback_id) {
                    completion.discard();
                }
            }
            Ok(())
        }

        fn finished(&mut self, playback_id: Uuid) {
            let mut state = self.0.0.lock().unwrap();
            if state.active == Some(playback_id) {
                state.active = None;
            }
        }

        fn shutdown(&mut self) -> Result<(), PlaybackError> {
            let mut state = self.0.0.lock().unwrap();
            state.shutdowns += 1;
            if state.fail_stop {
                return Err(PlaybackError::Backend("simulated stop failure".into()));
            }
            Ok(())
        }
    }

    fn setup(maximum_queue_items: usize) -> (PlaybackHandle, FakeControl) {
        let control = FakeControl::default();
        let backend_control = control.clone();
        let handle = PlaybackHandle::spawn(maximum_queue_items, move || {
            Ok(FakeBackend(backend_control))
        })
        .unwrap();
        (handle, control)
    }

    #[derive(Default)]
    struct MultiState {
        started: Vec<Uuid>,
        stopped: Vec<Uuid>,
        active: HashSet<Uuid>,
        completions: HashMap<Uuid, CompletionNotifier>,
    }

    #[derive(Clone, Default)]
    struct MultiControl(Arc<Mutex<MultiState>>);

    impl MultiControl {
        fn complete(&self, playback_id: Uuid) {
            self.0
                .lock()
                .unwrap()
                .completions
                .remove(&playback_id)
                .expect("missing completion")
                .complete();
        }

        fn started(&self) -> Vec<Uuid> {
            self.0.lock().unwrap().started.clone()
        }

        async fn wait_started(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.started().len() < count {
                assert!(Instant::now() < deadline, "playback actor timed out");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    }

    struct MultiBackend(MultiControl);

    impl PlaybackBackend for MultiBackend {
        fn start(
            &mut self,
            job: PlaybackJob,
            completion: CompletionNotifier,
        ) -> Result<(), PlaybackError> {
            let mut state = self.0.0.lock().unwrap();
            assert!(state.active.insert(job.id), "duplicate active playback ID");
            state.started.push(job.id);
            state.completions.insert(job.id, completion);
            Ok(())
        }

        fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError> {
            let mut state = self.0.0.lock().unwrap();
            if state.active.remove(&playback_id) {
                state.stopped.push(playback_id);
                if let Some(completion) = state.completions.remove(&playback_id) {
                    completion.discard();
                }
            }
            Ok(())
        }

        fn finished(&mut self, playback_id: Uuid) {
            self.0.0.lock().unwrap().active.remove(&playback_id);
        }
    }

    fn setup_multi(maximum_queue_items: usize) -> (PlaybackHandle, MultiControl) {
        setup_multi_with_capacity(maximum_queue_items, DEFAULT_INTERNAL_MIX_STREAM_CAPACITY)
    }

    fn setup_multi_with_capacity(
        maximum_queue_items: usize,
        maximum_active_items: usize,
    ) -> (PlaybackHandle, MultiControl) {
        let control = MultiControl::default();
        let backend_control = control.clone();
        let handle = PlaybackHandle::spawn_with_active_capacity(
            maximum_queue_items,
            maximum_active_items,
            move || Ok(MultiBackend(backend_control)),
        )
        .unwrap();
        (handle, control)
    }

    fn job(id: Uuid) -> PlaybackJob {
        PlaybackJob::speech(id, "test", 0.4)
    }

    async fn wait_status(
        handle: &PlaybackHandle,
        playback_id: Uuid,
        expected: PlaybackState,
    ) -> PlaybackStatus {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(status) = handle.status(playback_id).await.unwrap()
                && status.state == expected
            {
                return status;
            }
            assert!(Instant::now() < deadline, "playback status timed out");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn reports_accepted_playing_and_terminal_states() {
        let (handle, control) = setup(2);
        let active = Uuid::new_v4();
        let queued = Uuid::new_v4();
        let interrupt = Uuid::new_v4();

        assert_eq!(handle.status(Uuid::new_v4()).await.unwrap(), None);
        handle
            .submit(job(active), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(queued), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        assert_eq!(
            handle.status(active).await.unwrap(),
            Some(PlaybackStatus {
                playback_id: active,
                state: PlaybackState::Playing,
            })
        );
        assert_eq!(
            handle.status(queued).await.unwrap(),
            Some(PlaybackStatus {
                playback_id: queued,
                state: PlaybackState::Accepted,
            })
        );

        control.complete(active);
        wait_status(&handle, active, PlaybackState::Completed).await;
        wait_status(&handle, queued, PlaybackState::Playing).await;

        handle
            .submit(job(interrupt), ConcurrencyMode::Interrupt)
            .await
            .unwrap();
        wait_status(&handle, queued, PlaybackState::Interrupted).await;
        wait_status(&handle, interrupt, PlaybackState::Playing).await;

        control.fail(interrupt);
        wait_status(&handle, interrupt, PlaybackState::Failed).await;
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancels_queued_and_active_items_then_advances_fifo() {
        let (handle, control) = setup(3);
        let active = Uuid::new_v4();
        let removed = Uuid::new_v4();
        let next = Uuid::new_v4();
        for playback_id in [active, removed, next] {
            handle
                .submit(job(playback_id), ConcurrencyMode::Enqueue)
                .await
                .unwrap();
        }

        assert_eq!(
            handle.cancel(removed).await.unwrap(),
            Some(Cancellation {
                playback_id: removed,
                state: PlaybackState::Interrupted,
                cancelled: true,
            })
        );
        assert_eq!(
            handle.status(removed).await.unwrap().unwrap().state,
            PlaybackState::Interrupted
        );
        assert_eq!(control.started(), vec![active]);

        assert_eq!(
            handle.cancel(active).await.unwrap(),
            Some(Cancellation {
                playback_id: active,
                state: PlaybackState::Interrupted,
                cancelled: true,
            })
        );
        control.wait_started(2).await;
        assert_eq!(control.started(), vec![active, next]);
        assert_eq!(control.0.lock().unwrap().stopped, vec![active]);
        assert_eq!(
            handle.status(active).await.unwrap().unwrap().state,
            PlaybackState::Interrupted
        );
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_is_a_noop_for_terminal_and_unknown_ids() {
        let (handle, control) = setup(1);
        let completed = Uuid::new_v4();
        handle
            .submit(job(completed), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        control.complete(completed);
        wait_status(&handle, completed, PlaybackState::Completed).await;

        assert_eq!(
            handle.cancel(completed).await.unwrap(),
            Some(Cancellation {
                playback_id: completed,
                state: PlaybackState::Completed,
                cancelled: false,
            })
        );
        assert_eq!(handle.cancel(Uuid::new_v4()).await.unwrap(), None);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_stop_failure_preserves_state_and_pauses_fifo() {
        let (handle, control) = setup(1);
        let active = Uuid::new_v4();
        let queued = Uuid::new_v4();
        handle
            .submit(job(active), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(queued), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        control.0.lock().unwrap().fail_stop = true;

        assert!(matches!(
            handle.cancel(active).await,
            Err(PlaybackError::Backend(_))
        ));
        assert_eq!(
            handle.status(active).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        control.complete(active);
        wait_status(&handle, active, PlaybackState::Completed).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(control.started(), vec![active]);
        assert_eq!(
            handle.status(queued).await.unwrap().unwrap().state,
            PlaybackState::Accepted
        );
        assert!(handle.shutdown().await.is_err());
    }

    #[tokio::test]
    async fn snapshot_is_newest_first_without_playback_content() {
        let (handle, control) = setup(2);
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        handle
            .submit(job(first), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(second), ConcurrencyMode::Enqueue)
            .await
            .unwrap();

        assert_eq!(
            handle.snapshot().await.unwrap(),
            vec![
                PlaybackStatus {
                    playback_id: second,
                    state: PlaybackState::Accepted,
                },
                PlaybackStatus {
                    playback_id: first,
                    state: PlaybackState::Playing,
                },
            ]
        );
        control.complete(first);
        wait_status(&handle, second, PlaybackState::Playing).await;
        assert_eq!(
            handle.snapshot().await.unwrap()[0].state,
            PlaybackState::Playing
        );
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn emergency_stop_interrupts_active_and_every_queued_item() {
        let (handle, control) = setup(3);
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        for playback_id in ids {
            handle
                .submit(job(playback_id), ConcurrencyMode::Enqueue)
                .await
                .unwrap();
        }

        assert_eq!(
            handle.emergency_stop().await.unwrap(),
            EmergencyStop {
                interrupted_items: 3,
            }
        );
        assert_eq!(control.0.lock().unwrap().stopped, vec![ids[0]]);
        for playback_id in ids {
            assert_eq!(
                handle.status(playback_id).await.unwrap().unwrap().state,
                PlaybackState::Interrupted
            );
        }
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn emergency_stop_failure_discards_queue_but_preserves_active_state() {
        let (handle, control) = setup(2);
        let active = Uuid::new_v4();
        let queued = Uuid::new_v4();
        handle
            .submit(job(active), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(queued), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        control.0.lock().unwrap().fail_stop = true;

        assert!(matches!(
            handle.emergency_stop().await,
            Err(PlaybackError::Backend(_))
        ));
        assert_eq!(
            handle.status(active).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        assert_eq!(
            handle.status(queued).await.unwrap().unwrap().state,
            PlaybackState::Interrupted
        );
        assert!(handle.shutdown().await.is_err());
    }

    #[tokio::test]
    async fn completion_and_cancellation_race_to_one_terminal_state() {
        for _ in 0..32 {
            let (handle, control) = setup(1);
            let playback_id = Uuid::new_v4();
            handle
                .submit(job(playback_id), ConcurrencyMode::Enqueue)
                .await
                .unwrap();
            let completion = control.take_completion(playback_id);
            let cancel_handle = handle.clone();
            let cancel = tokio::spawn(async move { cancel_handle.cancel(playback_id).await });
            completion.complete();

            let cancellation = cancel.await.unwrap().unwrap().unwrap();
            let status = handle.status(playback_id).await.unwrap().unwrap();
            if cancellation.cancelled {
                assert_eq!(cancellation.state, PlaybackState::Interrupted);
                assert_eq!(status.state, PlaybackState::Interrupted);
            } else {
                assert_eq!(cancellation.state, PlaybackState::Completed);
                assert_eq!(status.state, PlaybackState::Completed);
            }
            handle.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn retains_only_the_newest_bounded_terminal_statuses() {
        let (handle, control) = setup(1);
        let mut playback_ids = Vec::new();
        for _ in 0..=PLAYBACK_STATUS_RETENTION_ITEMS {
            let playback_id = Uuid::new_v4();
            playback_ids.push(playback_id);
            handle
                .submit(job(playback_id), ConcurrencyMode::Enqueue)
                .await
                .unwrap();
            control.complete(playback_id);
            wait_status(&handle, playback_id, PlaybackState::Completed).await;
        }

        assert_eq!(handle.status(playback_ids[0]).await.unwrap(), None);
        assert_eq!(
            handle.status(playback_ids[1]).await.unwrap().unwrap().state,
            PlaybackState::Completed
        );
        assert_eq!(
            handle
                .status(*playback_ids.last().unwrap())
                .await
                .unwrap()
                .unwrap()
                .state,
            PlaybackState::Completed
        );
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn starts_immediately_when_idle() {
        let (handle, control) = setup(2);
        let id = Uuid::new_v4();

        assert_eq!(
            handle.submit(job(id), ConcurrencyMode::Enqueue).await,
            Ok(Acceptance { playback_id: id })
        );
        assert_eq!(control.started(), vec![id]);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn mix_uses_two_internal_slots_and_advances_each_id_independently() {
        let (handle, control) = setup_multi(3);
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let third = Uuid::new_v4();

        for playback_id in [first, second, third] {
            handle
                .submit(job(playback_id), ConcurrencyMode::Mix)
                .await
                .unwrap();
        }

        assert_eq!(control.started(), vec![first, second]);
        assert_eq!(
            handle.status(third).await.unwrap().unwrap().state,
            PlaybackState::Accepted
        );

        control.complete(second);
        wait_status(&handle, second, PlaybackState::Completed).await;
        control.wait_started(3).await;
        assert_eq!(control.started(), vec![first, second, third]);
        assert_eq!(
            handle.status(first).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        assert_eq!(
            handle.status(third).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );

        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn internal_mix_capacity_is_configurable_and_not_a_two_stream_ceiling() {
        let (handle, control) = setup_multi_with_capacity(2, 3);
        let ids = [
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        ];
        for playback_id in ids {
            handle
                .submit(job(playback_id), ConcurrencyMode::Mix)
                .await
                .unwrap();
        }

        assert_eq!(control.started(), ids[..3]);
        control.complete(ids[1]);
        control.wait_started(4).await;
        assert_eq!(control.started(), ids);
        handle.shutdown().await.unwrap();
    }

    #[test]
    fn zero_internal_mix_capacity_is_rejected() {
        let control = FakeControl::default();
        let result =
            PlaybackHandle::spawn_with_active_capacity(1, 0, move || Ok(FakeBackend(control)));
        assert!(
            matches!(result, Err(PlaybackError::Backend(message)) if message.contains("capacity"))
        );
    }

    #[tokio::test]
    async fn cancelling_one_mixed_item_preserves_its_peer_and_fills_the_slot() {
        let (handle, control) = setup_multi(2);
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let third = Uuid::new_v4();
        for playback_id in [first, second, third] {
            handle
                .submit(job(playback_id), ConcurrencyMode::Mix)
                .await
                .unwrap();
        }

        assert_eq!(
            handle.cancel(first).await.unwrap(),
            Some(Cancellation {
                playback_id: first,
                state: PlaybackState::Interrupted,
                cancelled: true,
            })
        );
        control.wait_started(3).await;
        {
            let state = control.0.lock().unwrap();
            assert_eq!(state.started, vec![first, second, third]);
            assert_eq!(state.stopped, vec![first]);
            assert_eq!(state.active, HashSet::from([second, third]));
        }
        assert_eq!(
            handle.status(second).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn enqueue_at_the_fifo_head_waits_for_every_mixed_item() {
        let (handle, control) = setup_multi(3);
        let mixed = [Uuid::new_v4(), Uuid::new_v4()];
        let enqueued = Uuid::new_v4();
        let later_mix = Uuid::new_v4();

        for playback_id in mixed {
            handle
                .submit(job(playback_id), ConcurrencyMode::Mix)
                .await
                .unwrap();
        }
        handle
            .submit(job(enqueued), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(later_mix), ConcurrencyMode::Mix)
            .await
            .unwrap();

        control.complete(mixed[0]);
        wait_status(&handle, mixed[0], PlaybackState::Completed).await;
        assert_eq!(control.started(), mixed);

        control.complete(mixed[1]);
        control.wait_started(3).await;
        assert_eq!(control.started(), vec![mixed[0], mixed[1], enqueued]);
        control.complete(enqueued);
        control.wait_started(4).await;
        assert_eq!(
            control.started(),
            vec![mixed[0], mixed[1], enqueued, later_mix]
        );

        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn interrupt_stops_every_mixed_item_before_replacement() {
        let (handle, control) = setup_multi(2);
        let mixed = [Uuid::new_v4(), Uuid::new_v4()];
        let replacement = Uuid::new_v4();
        for playback_id in mixed {
            handle
                .submit(job(playback_id), ConcurrencyMode::Mix)
                .await
                .unwrap();
        }

        handle
            .submit(job(replacement), ConcurrencyMode::Interrupt)
            .await
            .unwrap();

        {
            let state = control.0.lock().unwrap();
            assert_eq!(state.started, vec![mixed[0], mixed[1], replacement]);
            assert_eq!(
                state.stopped.iter().copied().collect::<HashSet<_>>(),
                mixed.into()
            );
            assert_eq!(state.active, HashSet::from([replacement]));
        }
        for playback_id in mixed {
            assert_eq!(
                handle.status(playback_id).await.unwrap().unwrap().state,
                PlaybackState::Interrupted
            );
        }
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn enqueued_items_play_in_fifo_order() {
        let (handle, control) = setup(3);
        let ids: Vec<_> = (0..3).map(|_| Uuid::new_v4()).collect();
        for id in &ids {
            handle
                .submit(job(*id), ConcurrencyMode::Enqueue)
                .await
                .unwrap();
        }

        assert_eq!(control.started(), ids[..1]);
        control.complete(ids[0]);
        control.wait_started(2).await;
        control.complete(ids[1]);
        control.wait_started(3).await;
        assert_eq!(control.started(), ids);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rejects_when_pending_fifo_is_full() {
        let (handle, _control) = setup(1);
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        handle
            .submit(job(a), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(b), ConcurrencyMode::Enqueue)
            .await
            .unwrap();

        assert_eq!(
            handle.submit(job(c), ConcurrencyMode::Enqueue).await,
            Err(PlaybackError::QueueFull)
        );
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn interrupt_stops_active_and_preserves_pending_fifo() {
        let (handle, control) = setup(3);
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let interrupt = Uuid::new_v4();
        for id in [a, b, c] {
            handle
                .submit(job(id), ConcurrencyMode::Enqueue)
                .await
                .unwrap();
        }

        handle
            .submit(job(interrupt), ConcurrencyMode::Interrupt)
            .await
            .unwrap();
        assert_eq!(control.started(), vec![a, interrupt]);
        assert_eq!(control.0.lock().unwrap().stopped, vec![a]);

        control.complete(interrupt);
        control.wait_started(3).await;
        control.complete(b);
        control.wait_started(4).await;
        assert_eq!(control.started(), vec![a, interrupt, b, c]);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn backend_failure_advances_pending_fifo() {
        let (handle, control) = setup(2);
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        handle
            .submit(job(a), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(b), ConcurrencyMode::Enqueue)
            .await
            .unwrap();

        control.fail(a);
        control.wait_started(2).await;
        assert_eq!(control.started(), vec![a, b]);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn dropped_completion_callback_fails_item_and_advances_fifo() {
        let (handle, control) = setup(2);
        let mut events = handle.subscribe();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        handle
            .submit(job(first), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(second), ConcurrencyMode::Enqueue)
            .await
            .unwrap();

        control.lose_callback(first);
        control.wait_started(2).await;
        assert_eq!(control.started(), vec![first, second]);

        let failed = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let event = events.recv().await.unwrap();
                if event.playback_id == first && event.state == PlaybackState::Failed {
                    break event;
                }
            }
        })
        .await
        .expect("callback-loss lifecycle event timed out");
        assert_eq!(
            failed.error.as_deref(),
            Some("playback backend dropped its completion callback")
        );
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn backend_panic_is_contained_to_actor_thread() {
        struct PanicBackend;

        impl PlaybackBackend for PanicBackend {
            fn start(
                &mut self,
                _job: PlaybackJob,
                _completion: CompletionNotifier,
            ) -> Result<(), PlaybackError> {
                // Exercise thread unwinding without invoking the process-global
                // panic hook. The Rust test harness captures that hook's output,
                // which can block a deliberately panicking background thread on
                // some Linux runners before its response sender is dropped.
                std::panic::resume_unwind(Box::new("simulated backend panic"));
            }

            fn stop(&mut self, _playback_id: Uuid) -> Result<(), PlaybackError> {
                Ok(())
            }
        }

        let handle = PlaybackHandle::spawn(1, || Ok(PanicBackend)).unwrap();
        let first = tokio::time::timeout(
            Duration::from_secs(2),
            handle.submit(job(Uuid::new_v4()), ConcurrencyMode::Enqueue),
        )
        .await
        .expect("panicking backend did not close the actor promptly");
        assert_eq!(first, Err(PlaybackError::ActorClosed));

        // The response sender is dropped while the actor thread is unwinding,
        // just before its command receiver is dropped. Join that deliberately
        // panicked thread so this assertion cannot race those two events on a
        // heavily loaded test runner.
        let join = handle
            .inner
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .expect("actor thread join handle was missing");
        assert!(join.join().is_err());

        let second = handle
            .submit(job(Uuid::new_v4()), ConcurrencyMode::Enqueue)
            .await;
        assert!(matches!(second, Err(PlaybackError::ActorClosed)));
    }

    #[test]
    fn backend_factory_panic_is_reported_as_actor_closed() {
        let result = PlaybackHandle::spawn::<_, FakeBackend>(1, || {
            std::panic::resume_unwind(Box::new("simulated backend initialization panic"))
        });
        assert!(matches!(result, Err(PlaybackError::ActorClosed)));
    }

    #[tokio::test]
    async fn failed_interrupt_start_restores_pending_fifo_progress() {
        let (handle, control) = setup(2);
        let active = Uuid::new_v4();
        let queued = Uuid::new_v4();
        let interrupt = Uuid::new_v4();
        handle
            .submit(job(active), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(queued), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        control.0.lock().unwrap().fail_on_start.insert(interrupt);

        assert!(matches!(
            handle
                .submit(job(interrupt), ConcurrencyMode::Interrupt)
                .await,
            Err(PlaybackError::Backend(_))
        ));
        control.wait_started(2).await;
        assert_eq!(control.started(), vec![active, queued]);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn failed_stop_marks_backend_unhealthy_and_pauses_fifo() {
        let (handle, control) = setup(2);
        let active = Uuid::new_v4();
        let queued = Uuid::new_v4();
        handle
            .submit(job(active), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(queued), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        control.0.lock().unwrap().fail_stop = true;

        assert!(matches!(
            handle
                .submit(job(Uuid::new_v4()), ConcurrencyMode::Interrupt)
                .await,
            Err(PlaybackError::Backend(_))
        ));
        control.complete(active);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(control.started(), vec![active]);
        assert!(matches!(
            handle
                .submit(job(Uuid::new_v4()), ConcurrencyMode::Enqueue)
                .await,
            Err(PlaybackError::Backend(_))
        ));
        assert!(handle.shutdown().await.is_err());
    }

    #[tokio::test]
    async fn concurrent_calls_follow_actor_acceptance_order() {
        let (handle, control) = setup(16);
        let mut events = handle.subscribe();
        let barrier = Arc::new(Barrier::new(9));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let handle = handle.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                let id = Uuid::new_v4();
                barrier.wait().await;
                handle
                    .submit(job(id), ConcurrencyMode::Enqueue)
                    .await
                    .unwrap();
                id
            }));
        }
        barrier.wait().await;
        for task in tasks {
            task.await.unwrap();
        }

        let mut accepted = Vec::new();
        while accepted.len() < 8 {
            let event = events.recv().await.unwrap();
            if event.state == PlaybackState::Accepted {
                accepted.push(event.playback_id);
            }
        }
        for index in 0..7 {
            control.wait_started(index + 1).await;
            let active = control.started()[index];
            control.complete(active);
        }
        control.wait_started(8).await;
        assert_eq!(control.started(), accepted);
        handle.shutdown().await.unwrap();
    }

    fn to(lanes: &[&str]) -> Vec<Delivery> {
        lanes
            .iter()
            .map(|lane| Delivery {
                lane: (*lane).to_owned(),
                job: job(Uuid::nil()),
            })
            .collect()
    }

    fn fail(control: &MultiControl, entry: Uuid) {
        control
            .0
            .lock()
            .unwrap()
            .completions
            .remove(&entry)
            .expect("missing completion")
            .fail("device dropped");
    }

    #[tokio::test]
    async fn each_device_has_its_own_queue() {
        let (handle, control) = setup_multi(4);
        let (desk, phone, desk_next) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let local = Namespace::Local;
        let enqueue = ConcurrencyMode::Enqueue;
        handle
            .submit_to(desk, local, to(&["desk"]), enqueue)
            .await
            .unwrap();
        // Another device doesn't wait for the desk.
        handle
            .submit_to(phone, local, to(&["phone"]), enqueue)
            .await
            .unwrap();
        control.wait_started(2).await;
        assert_eq!(control.started(), vec![desk, phone]);
        // The desk's own queue still holds the next desk item.
        handle
            .submit_to(desk_next, local, to(&["desk"]), enqueue)
            .await
            .unwrap();
        assert_eq!(
            handle.status(desk_next).await.unwrap().unwrap().state,
            PlaybackState::Accepted
        );
        // Interrupting the phone leaves the desk playing.
        let replacement = Uuid::new_v4();
        handle
            .submit_to(
                replacement,
                local,
                to(&["phone"]),
                ConcurrencyMode::Interrupt,
            )
            .await
            .unwrap();
        wait_status(&handle, phone, PlaybackState::Interrupted).await;
        assert_eq!(
            handle.status(desk).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        control.complete(desk);
        wait_status(&handle, desk_next, PlaybackState::Playing).await;
    }

    #[tokio::test]
    async fn a_tag_plays_one_item_on_every_device() {
        let (handle, control) = setup_multi(4);
        let item = Uuid::new_v4();
        let mut events = handle.subscribe();
        handle
            .submit_to(
                item,
                Namespace::Local,
                to(&["desk", "phone"]),
                ConcurrencyMode::Enqueue,
            )
            .await
            .unwrap();
        control.wait_started(2).await;
        let entries = control.started();
        assert_eq!(entries[0], item, "the first device keeps the playback ID");
        assert_ne!(entries[1], item);

        control.complete(entries[0]);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            handle.status(item).await.unwrap().unwrap().state,
            PlaybackState::Playing,
            "not complete while another device still plays it"
        );
        // A device dropping mid-item doesn't fail what another device played.
        fail(&control, entries[1]);
        wait_status(&handle, item, PlaybackState::Completed).await;

        // Agents and history see one item: accepted, playing, completed.
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            assert_eq!(event.playback_id, item);
            seen.push(event.state);
        }
        assert_eq!(
            seen,
            [
                PlaybackState::Accepted,
                PlaybackState::Playing,
                PlaybackState::Completed
            ]
        );
    }

    #[tokio::test]
    async fn an_item_fails_only_if_every_device_drops_it() {
        let (handle, control) = setup_multi(4);
        let item = Uuid::new_v4();
        handle
            .submit_to(
                item,
                Namespace::Local,
                to(&["desk", "phone"]),
                ConcurrencyMode::Enqueue,
            )
            .await
            .unwrap();
        control.wait_started(2).await;
        let entries = control.started();
        fail(&control, entries[0]);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            handle.status(item).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        fail(&control, entries[1]);
        wait_status(&handle, item, PlaybackState::Failed).await;
    }

    #[tokio::test]
    async fn cancelling_removes_an_item_from_every_device() {
        let (handle, control) = setup_multi(4);
        let local = Namespace::Local;
        let blocker = Uuid::new_v4();
        handle
            .submit_to(blocker, local, to(&["phone"]), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        // Plays on the desk now, waits behind the blocker on the phone.
        let item = Uuid::new_v4();
        handle
            .submit_to(
                item,
                local,
                to(&["desk", "phone"]),
                ConcurrencyMode::Enqueue,
            )
            .await
            .unwrap();
        control.wait_started(2).await;
        let cancelled = handle.cancel(item).await.unwrap().unwrap();
        assert!(cancelled.cancelled);
        assert_eq!(
            handle.status(item).await.unwrap().unwrap().state,
            PlaybackState::Interrupted
        );
        assert!(control.0.lock().unwrap().stopped.contains(&item));
        // The phone's queued copy is gone too: finishing the blocker starts nothing.
        control.complete(blocker);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(control.started().len(), 2);
    }

    #[tokio::test]
    async fn a_full_queue_on_any_device_refuses_the_whole_item() {
        let (handle, control) = setup_multi(1);
        let local = Namespace::Local;
        let enqueue = ConcurrencyMode::Enqueue;
        handle
            .submit_to(Uuid::new_v4(), local, to(&["phone"]), enqueue)
            .await
            .unwrap();
        handle
            .submit_to(Uuid::new_v4(), local, to(&["phone"]), enqueue)
            .await
            .unwrap();
        control.wait_started(1).await;
        let item = Uuid::new_v4();
        assert_eq!(
            handle
                .submit_to(item, local, to(&["desk", "phone"]), enqueue)
                .await,
            Err(PlaybackError::QueueFull)
        );
        assert_eq!(handle.status(item).await.unwrap(), None);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            control.started().len(),
            1,
            "nothing started on the desk either"
        );
    }

    /// Devices › Playback (design.md §9): a device's own queue is shorter
    /// than the server's; other devices keep the server's.
    #[tokio::test]
    async fn a_device_keeps_its_own_queue_length() {
        let (handle, control) = setup_multi(4);
        set_device_limits(HashMap::from([(
            "short-queue".to_owned(),
            DeviceLimits {
                master_volume: 1.0,
                queue_items: Some(1),
                mix_streams: None,
            },
        )]));
        let local = Namespace::Local;
        let enqueue = ConcurrencyMode::Enqueue;
        for _ in 0..2 {
            handle
                .submit_to(Uuid::new_v4(), local, to(&["short-queue"]), enqueue)
                .await
                .unwrap();
        }
        control.wait_started(1).await;
        assert_eq!(
            handle
                .submit_to(Uuid::new_v4(), local, to(&["short-queue"]), enqueue)
                .await,
            Err(PlaybackError::QueueFull)
        );
        for _ in 0..3 {
            handle
                .submit_to(Uuid::new_v4(), local, to(&["long-queue"]), enqueue)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn workspaces_cannot_see_or_stop_each_others_items() {
        let (handle, control) = setup_multi(4);
        let (work, home) = (Namespace::Workspace(1), Namespace::Workspace(2));
        let theirs = Uuid::new_v4();
        let ours = Uuid::new_v4();
        let enqueue = ConcurrencyMode::Enqueue;
        handle
            .submit_to(theirs, work, to(&["desk"]), enqueue)
            .await
            .unwrap();
        handle
            .submit_to(ours, home, to(&["phone"]), enqueue)
            .await
            .unwrap();
        control.wait_started(2).await;

        assert_eq!(handle.status_in(theirs, Some(home)).await.unwrap(), None);
        assert_eq!(handle.cancel_in(theirs, Some(home)).await.unwrap(), None);
        assert_eq!(
            handle
                .status_in(theirs, Some(work))
                .await
                .unwrap()
                .unwrap()
                .state,
            PlaybackState::Playing
        );

        // A workspace's stop covers its own items only.
        let stopped = handle.emergency_stop_in(Some(home)).await.unwrap();
        assert_eq!(stopped.interrupted_items, 1);
        assert_eq!(
            handle.status(ours).await.unwrap().unwrap().state,
            PlaybackState::Interrupted
        );
        assert_eq!(
            handle.status(theirs).await.unwrap().unwrap().state,
            PlaybackState::Playing
        );
        // The unscoped stop (the web UI's) covers everything.
        assert_eq!(handle.emergency_stop().await.unwrap().interrupted_items, 1);
        assert_eq!(
            handle.status(theirs).await.unwrap().unwrap().state,
            PlaybackState::Interrupted
        );
    }

    #[tokio::test]
    async fn shutdown_stops_active_and_discards_pending() {
        let (handle, control) = setup(2);
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        handle
            .submit(job(a), ConcurrencyMode::Enqueue)
            .await
            .unwrap();
        handle
            .submit(job(b), ConcurrencyMode::Enqueue)
            .await
            .unwrap();

        handle.shutdown().await.unwrap();
        let state = control.0.lock().unwrap();
        assert_eq!(state.started, vec![a]);
        assert_eq!(state.stopped, vec![a]);
        assert_eq!(state.shutdowns, 1);
    }
}
