//! The UtterPipe runtime worker: one provider process, speaking protocol
//! major 2 (UtterPipe SPEC-V2).
//!
//! Speech waits in one first-come, first-served queue and starts while the
//! provider has a free synthesis slot. Each synthesis gets its own audio
//! stream; its credit returns as its audio moves into playback, so a long
//! utterance never holds up another. Several speeches for one device play
//! as the playback layer mixes them (`playback.maximum_mix_streams`).

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, select};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    config::TtsConfig,
    playback::{
        AudioAdapter, CompletionNotifier, OutputTarget, PlaybackError, PreparedAudio, RodioAudio,
        TtsAdapter, TtsCapabilities,
    },
};

use super::{
    AudioDelivery, CANCELLATION_GRACE_MS, DeliveryMode, MAX_AUDIO_BYTES, ProviderError,
    SessionKind,
    client::{
        ABORT, Client, END, Frame, INITIAL_STREAM_WINDOW_BYTES, ensure_provider_directories,
        provider_directories, remote_error, write_credit, write_request,
    },
    decoder::{DecodedMessage, EncodedDecoder, EncodedFormat},
    discover_provider,
};

const PREBUFFER_MS: u64 = 200;
const MAX_QUEUED_MS: u64 = 2_000;
const QUEUED_SEGMENT_MS: u64 = 100;
/// How often queued audio moves into playback and credit returns.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);
/// Credit returns in batches of at least this much, unless the provider ran out.
const CREDIT_BATCH_BYTES: u64 = 64 * 1024;
/// The largest single `stream.credit` grant (SPEC-V2 §6).
const MAX_CREDIT_GRANT_BYTES: u64 = 16 * 1024 * 1024;
/// Decoded chunks held before the decoder is left to wait.
const MAX_DECODED_PENDING: usize = 64;
const WAV_FORMAT: &str = "audio/wav;codec=pcm_s16le";
const PCM_FORMAT: &str = "audio/pcm;codec=pcm_s16le";

enum WorkerCommand {
    Speak {
        text: String,
        utterance_options: Map<String, Value>,
        gain: f32,
        target: OutputTarget,
        completion: CompletionNotifier,
    },
    Stop {
        playback_id: Uuid,
        response: Sender<Result<(), PlaybackError>>,
    },
    Finished(Uuid),
    Shutdown(Sender<Result<(), PlaybackError>>),
}

pub struct UtterPipeTts {
    commands: Sender<WorkerCommand>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
    initialization: super::client::RuntimeInitialization,
}

impl UtterPipeTts {
    pub fn new(tts: TtsConfig, maximum_audio_seconds: u64) -> Result<Self, PlaybackError> {
        Self::new_with_audio(tts, maximum_audio_seconds, RodioAudio::new()?)
    }

    pub(crate) fn new_with_audio(
        tts: TtsConfig,
        maximum_audio_seconds: u64,
        audio: RodioAudio,
    ) -> Result<Self, PlaybackError> {
        let provider = tts
            .utterpipe()
            .ok_or_else(|| PlaybackError::Backend("UtterPipe provider is missing".into()))?;
        let slug = provider.provider.clone();
        let executable = discover_provider(&slug).map_err(playback_error)?;
        let (data, cache) = provider_directories(&slug).map_err(playback_error)?;
        ensure_provider_directories(&data, &cache).map_err(playback_error)?;
        let (commands, receiver) = crossbeam_channel::bounded(4);
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let join = thread::Builder::new()
            .name(format!("utterpipe-{slug}-runtime"))
            .spawn(move || {
                let mut worker = Worker::new(
                    WorkerLocation {
                        slug,
                        executable,
                        data,
                        cache,
                    },
                    tts,
                    maximum_audio_seconds,
                    receiver,
                    audio,
                );
                match worker.start_client() {
                    Ok(initialization) => {
                        let _ = ready_tx.send(Ok(initialization));
                        worker.run();
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(playback_error(error)));
                    }
                }
            })
            .map_err(|error| PlaybackError::Backend(error.to_string()))?;
        match ready_rx.recv_timeout(Duration::from_secs(125)) {
            Ok(Ok(initialization)) => Ok(Self {
                commands,
                join: Mutex::new(Some(join)),
                initialization,
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err(PlaybackError::Backend(
                    "UtterPipe runtime initialization timed out".into(),
                ))
            }
        }
    }

    pub(crate) fn initialization(&self) -> &super::client::RuntimeInitialization {
        &self.initialization
    }
}

impl TtsAdapter for UtterPipeTts {
    fn capabilities(&self) -> TtsCapabilities {
        TtsCapabilities {
            voice_id: None,
            completion_observable: true,
            stoppable: true,
            volume_controllable: true,
        }
    }

    fn speak(
        &mut self,
        text: String,
        gain: f32,
        completion: CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        self.speak_with_options_to(
            text,
            Map::new(),
            gain,
            &OutputTarget::SystemDefault,
            completion,
        )
    }

    fn speak_to(
        &mut self,
        text: String,
        gain: f32,
        target: &OutputTarget,
        completion: CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        self.speak_with_options_to(text, Map::new(), gain, target, completion)
    }

    fn speak_with_options_to(
        &mut self,
        text: String,
        utterance_options: Map<String, Value>,
        gain: f32,
        target: &OutputTarget,
        completion: CompletionNotifier,
    ) -> Result<(), PlaybackError> {
        self.commands
            .try_send(WorkerCommand::Speak {
                text,
                utterance_options,
                gain,
                target: target.clone(),
                completion,
            })
            .map_err(|_| {
                PlaybackError::Backend("UtterPipe runtime worker is busy or unavailable".into())
            })
    }

    fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.commands
            .send(WorkerCommand::Stop {
                playback_id,
                response: tx,
            })
            .map_err(|_| PlaybackError::Backend("UtterPipe runtime worker stopped".into()))?;
        rx.recv_timeout(Duration::from_millis(CANCELLATION_GRACE_MS + 500))
            .map_err(|_| {
                PlaybackError::Backend("UtterPipe stop acknowledgement timed out".into())
            })?
    }

    fn finished(&mut self, playback_id: Uuid) {
        let _ = self.commands.try_send(WorkerCommand::Finished(playback_id));
    }
}

impl Drop for UtterPipeTts {
    fn drop(&mut self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = self.commands.send(WorkerCommand::Shutdown(tx));
        let _ = rx.recv_timeout(Duration::from_secs(4));
        if let Some(join) = self
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = join.join();
        }
    }
}

/// One speech request: queued until a synthesis slot is free.
struct Speech {
    text: String,
    utterance_options: Map<String, Value>,
    gain: f32,
    target: OutputTarget,
    completion: CompletionNotifier,
}

/// Raw PCM on its way into playback: started after a short prebuffer, then
/// appended while the playback queue has room.
#[derive(Default)]
struct PcmFeed {
    format: Option<(u32, u16)>,
    /// Bytes past the last whole sample frame (data frames split anywhere).
    partial: Vec<u8>,
    pending: VecDeque<Vec<u8>>,
    pending_bytes: u64,
    total_bytes: u64,
    started: bool,
    /// No more PCM will arrive.
    finished: bool,
}

impl PcmFeed {
    fn with_format(sample_rate_hz: u32, channels: u16) -> Self {
        Self {
            format: Some((sample_rate_hz, channels)),
            ..Self::default()
        }
    }

    /// Adds PCM; misaligned leftovers wait for the next piece.
    fn push(&mut self, bytes: &[u8], maximum_audio_seconds: u64) -> Result<(), ProviderError> {
        let (sample_rate_hz, channels) = self.format.expect("format is known before PCM");
        let alignment = usize::from(channels) * 2;
        self.partial.extend_from_slice(bytes);
        let whole = self.partial.len() / alignment * alignment;
        if whole == 0 {
            return Ok(());
        }
        let rest = self.partial.split_off(whole);
        let chunk = std::mem::replace(&mut self.partial, rest);
        self.total_bytes += chunk.len() as u64;
        let bytes_per_second = u64::from(sample_rate_hz) * u64::from(channels) * 2;
        if maximum_audio_seconds != 0 && self.total_bytes > bytes_per_second * maximum_audio_seconds
        {
            return Err(ProviderError::Protocol(
                "audio exceeds the configured duration limit".into(),
            ));
        }
        self.pending_bytes += chunk.len() as u64;
        self.pending.push_back(chunk);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), ProviderError> {
        if !self.partial.is_empty() {
            return Err(ProviderError::Protocol(
                "PCM audio ends inside a sample frame".into(),
            ));
        }
        if self.total_bytes == 0 {
            return Err(ProviderError::Protocol(
                "synthesis produced no audio".into(),
            ));
        }
        self.finished = true;
        Ok(())
    }

    fn prebuffered(&self) -> bool {
        let Some((sample_rate_hz, channels)) = self.format else {
            return false;
        };
        let prebuffer = u64::from(sample_rate_hz) * u64::from(channels) * 2 * PREBUFFER_MS / 1000;
        self.pending_bytes >= prebuffer || self.finished && self.pending_bytes > 0
    }
}

/// Where a synthesis's stream goes.
enum Sink {
    /// Complete delivery: the whole payload, played once the request ends.
    Complete {
        content: Value,
        bytes: Vec<u8>,
        byte_length: u64,
    },
    /// Incremental raw PCM.
    Pcm(PcmFeed),
    /// Incremental Opus or MP3, decoded as it arrives.
    Encoded {
        decoder: EncodedDecoder,
        /// Received bytes the decoder has not taken yet.
        input: VecDeque<Vec<u8>>,
        /// The provider has ended the stream; close the decoder's input once
        /// `input` drains.
        input_ended: bool,
        feed: PcmFeed,
    },
    /// Decoded complete audio, played like incremental PCM.
    Decoded(PcmFeed),
}

impl Sink {
    fn feed(&mut self) -> Option<&mut PcmFeed> {
        match self {
            Self::Pcm(feed) | Self::Decoded(feed) | Self::Encoded { feed, .. } => Some(feed),
            Self::Complete { .. } => None,
        }
    }
}

/// One accepted `synthesis.start`, from the request until its audio is
/// handed to playback.
struct Synthesis {
    request_id: String,
    playback_id: Uuid,
    /// Until playback starts, which takes it.
    completion: Option<CompletionNotifier>,
    gain: f32,
    target: OutputTarget,
    delivery: AudioDelivery,
    stream: Option<u32>,
    sink: Option<Sink>,
    received: u64,
    /// Credit the provider still has on this stream.
    credit_left: u64,
    /// Consumed bytes whose credit is not yet returned.
    credit_owed: u64,
    /// Received bytes consumed so far (their credit owed or returned).
    consumed: u64,
    /// `END` arrived.
    ended: bool,
    /// The provider's terminal response arrived: its slot is free.
    terminal: bool,
    /// Stopped by the host: its audio is dropped and its credit returned.
    stopped: bool,
    /// Progress is overdue after this, unless the provider waits for credit.
    deadline: Instant,
    timeout: Duration,
}

impl Synthesis {
    fn holds_slot(&self) -> bool {
        !self.terminal
    }

    /// `bytes` of received audio left this worker's buffers.
    fn consume(&mut self, bytes: u64) {
        self.credit_owed += bytes;
        self.consumed += bytes;
    }
}

/// A `synthesis.cancel` awaiting its response, and what it must agree with.
struct Cancellation {
    request_id: String,
    accepted: Option<bool>,
    /// The original request's terminal: `Some(true)` when it was `cancelled`.
    terminal: Option<bool>,
    deadline: Instant,
}

struct Worker {
    slug: String,
    executable: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    tts: TtsConfig,
    commands: Receiver<WorkerCommand>,
    /// Speech waiting for a synthesis slot, first come, first served.
    queue: VecDeque<Speech>,
    active: Vec<Synthesis>,
    cancellations: Vec<(String, Cancellation)>,
    /// The provider's newest stream; streams count upward (SPEC-V2 §5.1).
    last_stream: u32,
    client: Option<Client>,
    audio: RodioAudio,
    restart_used: bool,
    maximum_audio_seconds: u64,
    expected_initialization: Option<super::client::RuntimeInitialization>,
}

struct WorkerLocation {
    slug: String,
    executable: PathBuf,
    data: PathBuf,
    cache: PathBuf,
}

enum Flow {
    Continue,
    Exit,
}

/// What woke the worker.
enum Wake {
    Command(Option<WorkerCommand>),
    Frame(Result<Frame, ProviderError>),
    Tick,
}

impl Worker {
    fn new(
        location: WorkerLocation,
        tts: TtsConfig,
        maximum_audio_seconds: u64,
        commands: Receiver<WorkerCommand>,
        audio: RodioAudio,
    ) -> Self {
        Self {
            slug: location.slug,
            executable: location.executable,
            data: location.data,
            cache: location.cache,
            tts,
            commands,
            queue: VecDeque::new(),
            active: Vec::new(),
            cancellations: Vec::new(),
            last_stream: 0,
            client: None,
            audio,
            restart_used: false,
            maximum_audio_seconds,
            expected_initialization: None,
        }
    }

    fn start_client(&mut self) -> Result<super::client::RuntimeInitialization, ProviderError> {
        let mut client = Client::spawn(
            &self.executable,
            &self.slug,
            SessionKind::Runtime,
            &self
                .tts
                .utterpipe()
                .expect("validated provider")
                .provider_environment,
        )?;
        let initialization = client
            .initialize(&self.tts, &self.data, &self.cache)?
            .ok_or_else(|| {
                ProviderError::Protocol("runtime initialization returned no schema".into())
            })?;
        if self
            .expected_initialization
            .as_ref()
            .is_some_and(|expected| expected != &initialization)
        {
            return Err(ProviderError::Protocol(
                "restarted provider changed its audio deliveries, slots, or utterance schema"
                    .into(),
            ));
        }
        self.expected_initialization = Some(initialization.clone());
        self.client = Some(client);
        self.last_stream = 0;
        Ok(initialization)
    }

    fn run(&mut self) {
        let ticker = crossbeam_channel::tick(PUMP_INTERVAL);
        loop {
            self.dispatch();
            let frames = self
                .client
                .as_ref()
                .map_or_else(crossbeam_channel::never, |client| client.frames.clone());
            let tick = if self.active.is_empty() && self.cancellations.is_empty() {
                crossbeam_channel::never()
            } else {
                ticker.clone()
            };
            let event = select! {
                recv(self.commands) -> command => Wake::Command(command.ok()),
                recv(frames) -> frame => Wake::Frame(frame.map_err(|_| {
                    ProviderError::Process("provider frame reader stopped".into())
                }).and_then(|frame| frame)),
                recv(tick) -> _ => Wake::Tick,
            };
            let outcome = match event {
                Wake::Command(None) => break,
                Wake::Command(Some(command)) => match self.command(command) {
                    Flow::Exit => break,
                    Flow::Continue => Ok(()),
                },
                Wake::Frame(frame) => frame.and_then(|frame| self.frame(frame)),
                Wake::Tick => self.pump(),
            };
            if let Err(error) = outcome {
                self.provider_failed(&error);
            }
        }
    }

    fn command(&mut self, command: WorkerCommand) -> Flow {
        match command {
            WorkerCommand::Speak {
                text,
                utterance_options,
                gain,
                target,
                completion,
            } => self.queue.push_back(Speech {
                text,
                utterance_options,
                gain,
                target,
                completion,
            }),
            WorkerCommand::Stop {
                playback_id,
                response,
            } => {
                let result = self.stop(playback_id);
                let _ = response.send(result);
            }
            WorkerCommand::Finished(playback_id) => self.audio.finished(playback_id),
            WorkerCommand::Shutdown(response) => {
                let _ = response.send(self.shutdown());
                return Flow::Exit;
            }
        }
        Flow::Continue
    }

    /// Starts queued speech while synthesis slots are free.
    fn dispatch(&mut self) {
        while !self.queue.is_empty() {
            if self.client.is_none()
                && let Err(error) = self.ensure_client_for_speech()
            {
                for speech in self.queue.drain(..) {
                    speech.completion.fail(error.clone());
                }
                return;
            }
            let slots = self
                .client
                .as_ref()
                .and_then(|client| client.runtime_initialization.as_ref())
                .map_or(1, |initialization| initialization.synthesis_slots);
            if self.active.iter().filter(|item| item.holds_slot()).count() >= slots {
                return;
            }
            let speech = self.queue.pop_front().expect("queue is not empty");
            if let Err(error) = self.start(speech) {
                self.provider_failed(&error);
            }
        }
    }

    fn start(&mut self, speech: Speech) -> Result<(), ProviderError> {
        let client = self.client.as_mut().expect("client checked");
        let initialization = client.runtime_initialization.as_ref().ok_or_else(|| {
            ProviderError::Protocol("runtime has no initialized delivery set".into())
        })?;
        let delivery = initialization
            .audio_deliveries
            .first()
            .cloned()
            .ok_or_else(|| ProviderError::Protocol("runtime has no usable delivery".into()))?;
        let effective_options = merge_utterance_options(
            &initialization.configured_utterance_options,
            speech.utterance_options,
        );
        if let Err(error) = super::schema::validate_request(
            &effective_options,
            Some(&initialization.utterance_options_schema),
        ) {
            speech.completion.fail(error);
            return Ok(());
        }
        let timeout = Duration::from_secs((15 + speech.text.chars().count() as u64 / 10).min(120));
        let request_id = client.next_request_id();
        write_request(
            client.writer()?,
            &request_id,
            "synthesis.start",
            json!({
                "text": speech.text,
                "audio_delivery": delivery,
                "utterance_options": effective_options,
            }),
        )?;
        self.active.push(Synthesis {
            request_id,
            playback_id: speech.completion.playback_id(),
            completion: Some(speech.completion),
            gain: speech.gain,
            target: speech.target,
            delivery,
            stream: None,
            sink: None,
            received: 0,
            credit_left: INITIAL_STREAM_WINDOW_BYTES,
            credit_owed: 0,
            consumed: 0,
            ended: false,
            terminal: false,
            stopped: false,
            deadline: Instant::now() + timeout,
            timeout,
        });
        Ok(())
    }

    /// Stop one speech: queued, being synthesized, or already playing.
    fn stop(&mut self, playback_id: Uuid) -> Result<(), PlaybackError> {
        if let Some(index) = self
            .queue
            .iter()
            .position(|speech| speech.completion.playback_id() == playback_id)
        {
            // The stop's answer is its end, as for stopped playback.
            let speech = self.queue.remove(index).expect("index is in range");
            speech.completion.discard();
            return Ok(());
        }
        let Some(index) = self
            .active
            .iter()
            .position(|item| item.playback_id == playback_id && !item.stopped)
        else {
            return self.audio.stop(playback_id);
        };
        let _ = self.audio.stop(playback_id);
        if let Some(completion) = self.active[index].completion.take() {
            completion.discard();
        }
        self.abandon(index, None)
            .map_err(|error| PlaybackError::Backend(playback_error_string(&error)))
    }

    /// Drops a synthesis's audio; while the provider still works on it,
    /// asks it to cancel. `failure` ends a completion still held.
    fn abandon(&mut self, index: usize, failure: Option<String>) -> Result<(), ProviderError> {
        let item = &mut self.active[index];
        match failure {
            Some(message) => {
                end_failed(
                    &mut self.audio,
                    item.playback_id,
                    item.completion.take(),
                    message,
                );
            }
            None => {
                item.completion = None;
                let _ = self.audio.stop(item.playback_id);
            }
        }
        item.stopped = true;
        item.sink = None;
        // Credit for everything buffered, so the provider can finish.
        let buffered = item.received - item.consumed;
        item.consume(buffered);
        if item.terminal {
            self.active.remove(index);
            return Ok(());
        }
        let request_id = item.request_id.clone();
        let client = self
            .client
            .as_mut()
            .expect("an active synthesis has a client");
        if !client.info.capabilities.cancellation {
            // It runs to its end; its audio is dropped as it arrives.
            return Ok(());
        }
        let cancel_id = client.next_request_id();
        write_request(
            client.writer()?,
            &cancel_id,
            "synthesis.cancel",
            json!({"request_id": request_id}),
        )?;
        self.cancellations.push((
            cancel_id,
            Cancellation {
                request_id,
                accepted: None,
                terminal: None,
                deadline: Instant::now() + Duration::from_millis(CANCELLATION_GRACE_MS),
            },
        ));
        Ok(())
    }

    fn frame(&mut self, frame: Frame) -> Result<(), ProviderError> {
        match frame {
            Frame::Data {
                stream,
                flags,
                bytes,
            } => self.data(stream, flags, bytes),
            Frame::Control(value) => match value.get("kind").and_then(Value::as_str) {
                Some("event") => self.event(&value),
                Some("response") => self.response(&value),
                _ => Err(ProviderError::Protocol("invalid control envelope".into())),
            },
        }
    }

    fn event(&mut self, value: &Value) -> Result<(), ProviderError> {
        let name = event_name(value)?;
        if name != "stream.open" {
            // Advisory events are ignored (v1 §6).
            return Ok(());
        }
        let params = &value["params"];
        let stream = params["stream"]
            .as_u64()
            .and_then(|stream| u32::try_from(stream).ok())
            .filter(|stream| stream % 2 == 1 && *stream > self.last_stream)
            .ok_or_else(|| ProviderError::Protocol("stream.open number is invalid".into()))?;
        self.last_stream = stream;
        let request_id = params["request_id"].as_str().unwrap_or_default();
        let maximum_audio_seconds = self.maximum_audio_seconds;
        let item = self
            .active
            .iter_mut()
            .find(|item| item.request_id == request_id && !item.terminal)
            .ok_or_else(|| {
                ProviderError::Protocol("stream.open names no active synthesis".into())
            })?;
        if item.stream.replace(stream).is_some() {
            return Err(ProviderError::Protocol(
                "a synthesis opened a second stream".into(),
            ));
        }
        let content = &params["content"];
        let sink = open_sink(content, &item.delivery, maximum_audio_seconds)?;
        if !item.stopped {
            item.sink = Some(sink);
        }
        Ok(())
    }

    fn data(&mut self, stream: u32, flags: u8, bytes: Vec<u8>) -> Result<(), ProviderError> {
        let maximum_audio_seconds = self.maximum_audio_seconds;
        let accepted_cancel = |request_id: &str| {
            self.cancellations
                .iter()
                .any(|(_, cancel)| cancel.request_id == request_id && cancel.accepted == Some(true))
        };
        let index = self
            .active
            .iter()
            .position(|item| item.stream == Some(stream) && !item.ended)
            .ok_or_else(|| ProviderError::Protocol("data on a stream that is not open".into()))?;
        if !bytes.is_empty() && accepted_cancel(&self.active[index].request_id) {
            return Err(ProviderError::Protocol(
                "provider sent audio after accepting cancellation".into(),
            ));
        }
        let item = &mut self.active[index];
        let length = bytes.len() as u64;
        if length > item.credit_left {
            return Err(ProviderError::Protocol(
                "provider sent more audio than its credit".into(),
            ));
        }
        item.credit_left -= length;
        item.received += length;
        if item.received > MAX_AUDIO_BYTES {
            return Err(ProviderError::Protocol(
                "audio exceeds negotiated bound".into(),
            ));
        }
        item.deadline = Instant::now() + item.timeout;
        if flags & (END | ABORT) != 0 {
            item.ended = true;
        }
        if item.stopped {
            item.consume(length);
            return Ok(());
        }
        if flags & ABORT != 0 {
            // The error response follows; nothing of this stream plays.
            item.sink = None;
            return Ok(());
        }
        match item.sink.as_mut() {
            Some(Sink::Complete {
                bytes: payload,
                byte_length,
                ..
            }) => {
                if payload.len() as u64 + length > *byte_length {
                    return Err(ProviderError::Protocol(
                        "complete audio exceeds its announced length".into(),
                    ));
                }
                payload.extend_from_slice(&bytes);
                // Complete audio is needed whole: its credit returns at once.
                item.consume(length);
            }
            Some(Sink::Pcm(feed)) => feed.push(&bytes, maximum_audio_seconds)?,
            Some(Sink::Encoded {
                input, input_ended, ..
            }) => {
                if !bytes.is_empty() {
                    input.push_back(bytes);
                }
                *input_ended |= flags & END != 0;
            }
            Some(Sink::Decoded(_)) | None => {
                return Err(ProviderError::Protocol(
                    "data arrived for a stream without a sink".into(),
                ));
            }
        }
        self.flush_credit(index)
    }

    fn response(&mut self, value: &Value) -> Result<(), ProviderError> {
        let id = value.get("id").and_then(Value::as_str).unwrap_or_default();
        if let Some(position) = self
            .cancellations
            .iter()
            .position(|(cancel_id, _)| cancel_id == id)
        {
            return self.cancel_response(position, value);
        }
        let index = self
            .active
            .iter()
            .position(|item| item.request_id == id && !item.terminal)
            .ok_or_else(|| ProviderError::Protocol("response names no active request".into()))?;
        self.active[index].terminal = true;
        let outcome = response_result(value);
        let cancelled =
            matches!(&outcome, Err(ProviderError::Remote { code, .. }) if code == "cancelled");
        if let Some((_, cancel)) = self
            .cancellations
            .iter_mut()
            .find(|(_, cancel)| cancel.request_id == id)
        {
            match cancel.accepted {
                Some(true) if cancelled => {
                    self.cancellations
                        .retain(|(_, cancel)| cancel.request_id != id);
                }
                Some(true) => {
                    return Err(ProviderError::Protocol(
                        "accepted cancellation did not end with a cancelled error".into(),
                    ));
                }
                _ => cancel.terminal = Some(cancelled),
            }
        }
        if self.active[index].stopped {
            self.active.remove(index);
            return Ok(());
        }
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                let message = playback_error_string(&error);
                let mut item = self.active.remove(index);
                end_failed(
                    &mut self.audio,
                    item.playback_id,
                    item.completion.take(),
                    message,
                );
                return if matches!(error, ProviderError::Remote { .. }) {
                    Ok(())
                } else {
                    Err(error)
                };
            }
        };
        let stream = result
            .get("audio")
            .and_then(|audio| audio.get("stream"))
            .and_then(Value::as_u64);
        let item = &mut self.active[index];
        if item.stream.map(u64::from) != stream || !item.ended {
            return Err(ProviderError::Protocol(
                "synthesis result does not name its ended audio stream".into(),
            ));
        }
        let finished = match item.sink.as_mut() {
            Some(Sink::Complete {
                content,
                bytes,
                byte_length,
            }) => {
                if bytes.len() as u64 != *byte_length {
                    return Err(ProviderError::Protocol(
                        "complete audio length does not match its stream".into(),
                    ));
                }
                Some((content.clone(), std::mem::take(bytes)))
            }
            Some(Sink::Pcm(feed)) => {
                feed.finish()?;
                None
            }
            Some(Sink::Encoded { input_ended, .. }) => {
                *input_ended = true;
                None
            }
            Some(Sink::Decoded(_)) | None => {
                return Err(ProviderError::Protocol(
                    "synthesis ended without audio".into(),
                ));
            }
        };
        if let Some((content, bytes)) = finished {
            match self.play_complete(index, &content, bytes) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(error @ ProviderError::Output(_)) => {
                    let message = playback_error_string(&error);
                    tracing::warn!(%message, "speech couldn't be played");
                    return self.abandon(index, Some(message));
                }
                Err(error) => return Err(error),
            }
        }
        self.pump_one(index).map(|_| ())
    }

    /// Complete audio: WAV plays directly (`true`: the synthesis is done);
    /// encoded audio is decoded, then fed like incremental PCM.
    fn play_complete(
        &mut self,
        index: usize,
        content: &Value,
        bytes: Vec<u8>,
    ) -> Result<bool, ProviderError> {
        let format = content["format"].as_str().unwrap_or_default();
        let item = &mut self.active[index];
        if format == WAV_FORMAT {
            validate_pcm_wav(&bytes, content)?;
            let prepared = PreparedAudio::from_memory(bytes).map_err(|error| {
                ProviderError::Protocol(format!("provider returned invalid PCM WAV: {error}"))
            })?;
            if self.maximum_audio_seconds != 0
                && prepared.info().duration > Duration::from_secs(self.maximum_audio_seconds)
            {
                return Err(ProviderError::Protocol(
                    "complete audio exceeds the configured duration limit".into(),
                ));
            }
            let completion = item.completion.take().expect("completion is held");
            self.audio
                .play_to(prepared, item.gain, &item.target, completion)
                .map_err(|error| ProviderError::Output(error.to_string()))?;
            self.active.remove(index);
            return Ok(true);
        }
        let encoded = EncodedFormat::parse(format).ok_or_else(|| {
            ProviderError::Protocol("complete audio format is unsupported".into())
        })?;
        let (sample_rate_hz, channels, chunks) = decode_complete(
            encoded,
            bytes,
            self.maximum_audio_seconds,
            Instant::now() + item.timeout,
        )?;
        let mut feed = PcmFeed::with_format(sample_rate_hz, channels);
        for chunk in chunks {
            feed.push(&chunk, 0)?;
        }
        feed.finish()?;
        item.sink = Some(Sink::Decoded(feed));
        Ok(false)
    }

    /// Periodic work: decoding, feeding playback, credit, and deadlines.
    fn pump(&mut self) -> Result<(), ProviderError> {
        let now = Instant::now();
        if self
            .cancellations
            .iter()
            .any(|(_, cancel)| now >= cancel.deadline)
        {
            return Err(ProviderError::Process(
                "provider did not settle a cancellation in time".into(),
            ));
        }
        let mut index = 0;
        while index < self.active.len() {
            if self.pump_one(index)? {
                index += 1;
            }
        }
        Ok(())
    }

    /// One synthesis's step; `false` when it was removed.
    fn pump_one(&mut self, index: usize) -> Result<bool, ProviderError> {
        let item = &mut self.active[index];
        if item.stopped {
            if item.terminal {
                self.active.remove(index);
                return Ok(false);
            }
            self.flush_credit(index)?;
            return Ok(true);
        }
        // Overdue only while the provider has credit to make progress with.
        if !item.terminal && item.credit_left > 0 && Instant::now() >= item.deadline {
            tracing::warn!(provider = %self.slug, "UtterPipe synthesis timed out");
            self.abandon(index, Some("UtterPipe synthesis timed out".into()))?;
            return Ok(true);
        }
        let failure = match self.feed(index) {
            Ok(done) if done => {
                self.active.remove(index);
                return Ok(false);
            }
            Ok(_) => None,
            Err(error @ ProviderError::Output(_)) => {
                let message = playback_error_string(&error);
                tracing::warn!(%message, "speech couldn't be played");
                self.abandon(index, Some(message))?;
                return Ok(true);
            }
            Err(error @ (ProviderError::Protocol(_) | ProviderError::Remote { .. })) => {
                Some(playback_error_string(&error))
            }
            Err(error) => return Err(error),
        };
        if let Some(message) = failure {
            tracing::warn!(provider = %self.slug, %message, "UtterPipe audio failed");
            self.abandon(index, Some(message))?;
            return Ok(true);
        }
        self.flush_credit(index)?;
        Ok(true)
    }

    /// Moves decoded and received PCM into playback. `true` once all of it
    /// is there and playback was told the stream ended.
    fn feed(&mut self, index: usize) -> Result<bool, ProviderError> {
        let item = &mut self.active[index];
        if let Some(Sink::Encoded {
            decoder,
            input,
            input_ended,
            feed,
        }) = item.sink.as_mut()
        {
            while let Some(bytes) = input.pop_front() {
                let length = bytes.len() as u64;
                let sender = decoder.input.as_ref().expect("decoder input is open");
                match sender.try_send(bytes) {
                    Ok(()) => {
                        item.credit_owed += length;
                        item.consumed += length;
                    }
                    Err(crossbeam_channel::TrySendError::Full(bytes)) => {
                        input.push_front(bytes);
                        break;
                    }
                    Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                        return Err(ProviderError::Protocol(
                            "encoded decoder stopped before consuming the stream".into(),
                        ));
                    }
                }
            }
            if input.is_empty() && *input_ended && item.terminal && decoder.input.is_some() {
                decoder.finish_input();
            }
            // Decoded audio waits in `feed`; stop taking more past the
            // playback queue's worth, so the decoder (and credit) wait too.
            // Once the decoder said Complete its thread is gone: stop asking.
            while !feed.finished && feed.pending.len() < MAX_DECODED_PENDING {
                match decoder.output.try_recv() {
                    Ok(DecodedMessage::Pcm {
                        sample_rate_hz,
                        channels,
                        bytes,
                    }) => {
                        validate_pcm(sample_rate_hz, channels)?;
                        if feed
                            .format
                            .is_some_and(|format| format != (sample_rate_hz, channels))
                        {
                            return Err(ProviderError::Protocol(
                                "decoded audio changes sample format mid-stream".into(),
                            ));
                        }
                        feed.format = Some((sample_rate_hz, channels));
                        feed.push(&bytes, 0)?;
                    }
                    Ok(DecodedMessage::Complete) => {
                        feed.finish()?;
                        break;
                    }
                    Ok(DecodedMessage::Failed(error)) => {
                        return Err(ProviderError::Protocol(format!(
                            "provider returned invalid encoded audio: {error}"
                        )));
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        return Err(ProviderError::Protocol(
                            "encoded decoder stopped without a terminal result".into(),
                        ));
                    }
                }
            }
        }
        let raw_pcm = matches!(item.sink, Some(Sink::Pcm(_)));
        let Some(feed) = item.sink.as_mut().and_then(Sink::feed) else {
            return Ok(false);
        };
        let Some((sample_rate_hz, channels)) = feed.format else {
            return Ok(false);
        };
        if !feed.started {
            if !feed.prebuffered() {
                return Ok(false);
            }
            let completion = item.completion.take().expect("completion is held");
            self.audio
                .start_incremental(
                    sample_rate_hz,
                    channels,
                    item.gain,
                    &item.target,
                    completion,
                )
                .map_err(|error| ProviderError::Output(error.to_string()))?;
            feed.started = true;
        }
        let bytes_per_second = u64::from(sample_rate_hz) * u64::from(channels) * 2;
        let alignment = usize::from(channels) * 2;
        let segment_bytes = ((bytes_per_second / 10) as usize / alignment).max(1) * alignment;
        let room = (MAX_QUEUED_MS / QUEUED_SEGMENT_MS) as usize;
        let mut appended = 0_u64;
        while let Some(chunk) = feed.pending.front_mut() {
            if self
                .audio
                .incremental_queue_len(item.playback_id)
                .map_err(|error| ProviderError::Output(error.to_string()))?
                >= room
            {
                break;
            }
            let length = chunk.len().min(segment_bytes);
            let segment: Vec<u8> = chunk.drain(..length).collect();
            if chunk.is_empty() {
                feed.pending.pop_front();
            }
            feed.pending_bytes -= length as u64;
            self.audio
                .append_incremental(item.playback_id, sample_rate_hz, channels, &segment)
                .map_err(|error| ProviderError::Output(error.to_string()))?;
            appended += length as u64;
        }
        let done = feed.finished && feed.pending.is_empty();
        if raw_pcm {
            item.consume(appended);
        }
        if done && item.terminal {
            self.audio
                .finish_incremental(item.playback_id)
                .map_err(|error| ProviderError::Output(error.to_string()))?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns owed credit in batches; nothing for an ended stream.
    fn flush_credit(&mut self, index: usize) -> Result<(), ProviderError> {
        let item = &mut self.active[index];
        let Some(stream) = item.stream else {
            return Ok(());
        };
        if item.ended {
            item.credit_owed = 0;
            return Ok(());
        }
        // Small grants are batched, unless the provider is out of credit.
        if item.credit_owed == 0 || item.credit_owed < CREDIT_BATCH_BYTES && item.credit_left > 0 {
            return Ok(());
        }
        let grant = item.credit_owed.min(MAX_CREDIT_GRANT_BYTES);
        item.credit_owed -= grant;
        item.credit_left += grant;
        let client = self
            .client
            .as_ref()
            .expect("an active synthesis has a client");
        write_credit(client.writer()?, stream, grant)
    }

    fn cancel_response(&mut self, position: usize, value: &Value) -> Result<(), ProviderError> {
        let accepted = response_result(value)?
            .get("accepted")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                ProviderError::Protocol("cancellation response omitted accepted".into())
            })?;
        let cancel = &mut self.cancellations[position].1;
        match (accepted, cancel.terminal) {
            (true, Some(_)) => Err(ProviderError::Protocol(
                "provider accepted cancellation after the synthesis terminal response".into(),
            )),
            (false, None) => Err(ProviderError::Protocol(
                "provider rejected cancellation before the synthesis terminal response".into(),
            )),
            (false, Some(_)) => {
                self.cancellations.remove(position);
                Ok(())
            }
            (true, None) => {
                cancel.accepted = Some(true);
                Ok(())
            }
        }
    }

    /// The provider broke the protocol or died: end everything it held and
    /// drop it. The next speech restarts it (once).
    fn provider_failed(&mut self, error: &ProviderError) {
        tracing::warn!(provider = %self.slug, %error, "UtterPipe provider failed");
        let message = playback_error_string(error);
        for mut item in self.active.drain(..) {
            end_failed(
                &mut self.audio,
                item.playback_id,
                item.completion.take(),
                message.clone(),
            );
        }
        self.cancellations.clear();
        if let Some(mut client) = self.client.take() {
            client.terminate();
        }
    }

    fn shutdown(&mut self) -> Result<(), PlaybackError> {
        for speech in self.queue.drain(..) {
            speech.completion.fail("Agent Speak is shutting down");
        }
        let mut pending: std::collections::HashSet<String> = self
            .cancellations
            .drain(..)
            .map(|(cancel_id, _)| cancel_id)
            .collect();
        for mut item in self.active.drain(..) {
            end_failed(
                &mut self.audio,
                item.playback_id,
                item.completion.take(),
                "Agent Speak is shutting down".into(),
            );
            if !item.terminal {
                pending.insert(item.request_id);
            }
        }
        let audio_result = self.audio.shutdown();
        let provider_result = self
            .client
            .take()
            .map(|client| client.shutdown_with_active(&pending))
            .transpose()
            .map_err(playback_error);
        audio_result.and(provider_result.map(|_| ()))
    }

    fn ensure_client_for_speech(&mut self) -> Result<(), String> {
        if self.client.is_some() {
            return Ok(());
        }
        if self.restart_used {
            return Err("UtterPipe runtime is unavailable after its one restart".into());
        }
        self.restart_used = true;
        self.start_client()
            .map(|_| ())
            .map_err(|error| playback_error(error).to_string())
    }
}

/// The sink a `stream.open` content description calls for (SPEC-V2 §5.2).
fn open_sink(
    content: &Value,
    delivery: &AudioDelivery,
    maximum_audio_seconds: u64,
) -> Result<Sink, ProviderError> {
    let mode = match delivery.mode {
        DeliveryMode::Complete => "complete",
        DeliveryMode::Incremental => "incremental",
    };
    if content.get("type").and_then(Value::as_str) != Some("audio")
        || content.get("mode").and_then(Value::as_str) != Some(mode)
        || content.get("format").and_then(Value::as_str) != Some(delivery.format.as_str())
    {
        return Err(ProviderError::Protocol(
            "stream content does not match the selected audio delivery".into(),
        ));
    }
    let encoded = EncodedFormat::parse(&delivery.format);
    let sample_format = if encoded.is_some() {
        validate_encoded_sample_metadata(content)?;
        None
    } else {
        let sample_rate_hz = content
            .get("sample_rate_hz")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| ProviderError::Protocol("audio sample rate is invalid".into()))?;
        let channels = content
            .get("channels")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .ok_or_else(|| ProviderError::Protocol("audio channels are invalid".into()))?;
        validate_pcm(sample_rate_hz, channels)?;
        Some((sample_rate_hz, channels))
    };
    if delivery.mode == DeliveryMode::Complete {
        let byte_length = content
            .get("byte_length")
            .and_then(Value::as_u64)
            .filter(|length| (1..=MAX_AUDIO_BYTES).contains(length))
            .ok_or_else(|| {
                ProviderError::Protocol("complete audio byte_length is invalid".into())
            })?;
        if encoded.is_none() && delivery.format != WAV_FORMAT {
            return Err(ProviderError::Protocol(
                "complete audio format is unsupported".into(),
            ));
        }
        return Ok(Sink::Complete {
            content: content.clone(),
            bytes: Vec::new(),
            byte_length,
        });
    }
    if content.get("byte_length").is_some() {
        return Err(ProviderError::Protocol(
            "incremental audio must not announce a length".into(),
        ));
    }
    match (encoded, sample_format) {
        (Some(format), _) => Ok(Sink::Encoded {
            decoder: EncodedDecoder::spawn(format, maximum_audio_seconds)
                .map_err(ProviderError::Process)?,
            input: VecDeque::new(),
            input_ended: false,
            feed: PcmFeed::default(),
        }),
        (None, Some((sample_rate_hz, channels))) if delivery.format == PCM_FORMAT => {
            Ok(Sink::Pcm(PcmFeed::with_format(sample_rate_hz, channels)))
        }
        _ => Err(ProviderError::Protocol(
            "incremental audio format is unsupported".into(),
        )),
    }
}

fn merge_utterance_options(
    configured: &Map<String, Value>,
    request: Map<String, Value>,
) -> Map<String, Value> {
    let mut effective = configured.clone();
    effective.extend(request);
    effective
}

fn validate_pcm(sample_rate: u32, channels: u16) -> Result<(), ProviderError> {
    if !(8_000..=96_000).contains(&sample_rate) || !(1..=2).contains(&channels) {
        return Err(ProviderError::Protocol(
            "audio sample rate or channel count is outside bounds".into(),
        ));
    }
    Ok(())
}

fn validate_encoded_sample_metadata(metadata: &Value) -> Result<(), ProviderError> {
    if metadata.get("sample_rate_hz").is_some() || metadata.get("channels").is_some() {
        return Err(ProviderError::Protocol(
            "self-describing encoded audio must omit sample metadata".into(),
        ));
    }
    Ok(())
}

/// End a speech that failed: its completion fails, whether the runtime
/// still holds it or, once its audio started, the output does.
fn end_failed(
    audio: &mut RodioAudio,
    playback_id: Uuid,
    completion: Option<CompletionNotifier>,
    message: String,
) {
    match completion {
        Some(completion) => {
            completion.fail(message);
            let _ = audio.stop(playback_id);
        }
        None => {
            let _ = audio.abort(playback_id, message);
        }
    }
}

fn decode_complete(
    format: EncodedFormat,
    bytes: Vec<u8>,
    maximum_audio_seconds: u64,
    deadline: Instant,
) -> Result<(u32, u16, Vec<Vec<u8>>), ProviderError> {
    let mut decoder =
        EncodedDecoder::spawn(format, maximum_audio_seconds).map_err(ProviderError::Process)?;
    decoder
        .input
        .as_ref()
        .expect("decoder input is open")
        .send(bytes)
        .map_err(|_| ProviderError::Process("encoded decoder stopped before input".into()))?;
    decoder.finish_input();
    let mut sample_rate = None;
    let mut channels = None;
    let mut chunks = Vec::new();
    loop {
        let message = decoder
            .output
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                crossbeam_channel::RecvTimeoutError::Timeout => ProviderError::Timeout,
                crossbeam_channel::RecvTimeoutError::Disconnected => ProviderError::Process(
                    "encoded decoder stopped without a terminal result".into(),
                ),
            })?;
        match message {
            DecodedMessage::Pcm {
                sample_rate_hz,
                channels: decoded_channels,
                bytes,
            } => {
                if sample_rate.is_some_and(|value| value != sample_rate_hz)
                    || channels.is_some_and(|value| value != decoded_channels)
                {
                    return Err(ProviderError::Protocol(
                        "decoded audio changes sample format mid-stream".into(),
                    ));
                }
                sample_rate = Some(sample_rate_hz);
                channels = Some(decoded_channels);
                chunks.push(bytes);
            }
            DecodedMessage::Complete => {
                return match (sample_rate, channels, chunks.is_empty()) {
                    (Some(sample_rate), Some(channels), false) => {
                        Ok((sample_rate, channels, chunks))
                    }
                    _ => Err(ProviderError::Protocol(
                        "encoded audio contains no decodable samples".into(),
                    )),
                };
            }
            DecodedMessage::Failed(error) => {
                return Err(ProviderError::Protocol(format!(
                    "provider returned invalid encoded audio: {error}"
                )));
            }
        }
    }
}

fn validate_pcm_wav(bytes: &[u8], metadata: &Value) -> Result<(), ProviderError> {
    if bytes.len() < 44 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(ProviderError::Protocol(
            "complete audio is not RIFF/WAVE".into(),
        ));
    }
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if riff_size.checked_add(8) != Some(bytes.len()) {
        return Err(ProviderError::Protocol(
            "WAV RIFF size is inconsistent".into(),
        ));
    }
    let mut position: usize = 12;
    let mut format = None;
    let mut data_length = None;
    while position
        .checked_add(8)
        .is_some_and(|end| end <= bytes.len())
    {
        let chunk_id = &bytes[position..position + 4];
        let chunk_length =
            u32::from_le_bytes(bytes[position + 4..position + 8].try_into().unwrap()) as usize;
        let start = position + 8;
        let end = start
            .checked_add(chunk_length)
            .ok_or_else(|| ProviderError::Protocol("WAV chunk size overflow".into()))?;
        if end > bytes.len() {
            return Err(ProviderError::Protocol(
                "WAV chunk exceeds container".into(),
            ));
        }
        if chunk_id == b"fmt " {
            if format.is_some() || chunk_length < 16 {
                return Err(ProviderError::Protocol(
                    "WAV fmt chunk is missing, duplicate, or short".into(),
                ));
            }
            let encoding = u16::from_le_bytes(bytes[start..start + 2].try_into().unwrap());
            let channels = u16::from_le_bytes(bytes[start + 2..start + 4].try_into().unwrap());
            let sample_rate = u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap());
            let byte_rate = u32::from_le_bytes(bytes[start + 8..start + 12].try_into().unwrap());
            let block_align = u16::from_le_bytes(bytes[start + 12..start + 14].try_into().unwrap());
            let bits = u16::from_le_bytes(bytes[start + 14..start + 16].try_into().unwrap());
            let expected_align = channels.checked_mul(2);
            let expected_rate =
                expected_align.and_then(|align| sample_rate.checked_mul(u32::from(align)));
            if encoding != 1
                || bits != 16
                || Some(block_align) != expected_align
                || Some(byte_rate) != expected_rate
            {
                return Err(ProviderError::Protocol(
                    "WAV is not internally consistent PCM16".into(),
                ));
            }
            validate_pcm(sample_rate, channels)?;
            format = Some((sample_rate, channels, block_align));
        } else if chunk_id == b"data" && data_length.replace(chunk_length).is_some() {
            return Err(ProviderError::Protocol(
                "WAV contains duplicate data chunks".into(),
            ));
        }
        if chunk_length & 1 == 1 && end == bytes.len() {
            return Err(ProviderError::Protocol(
                "odd WAV chunk is missing its padding byte".into(),
            ));
        }
        position = end
            .checked_add(chunk_length & 1)
            .ok_or_else(|| ProviderError::Protocol("WAV chunk offset overflow".into()))?;
    }
    if position != bytes.len() {
        return Err(ProviderError::Protocol(
            "WAV contains a truncated trailing chunk header".into(),
        ));
    }
    let (sample_rate, channels, block_align) =
        format.ok_or_else(|| ProviderError::Protocol("WAV omitted fmt chunk".into()))?;
    let data_length =
        data_length.ok_or_else(|| ProviderError::Protocol("WAV omitted data chunk".into()))?;
    if data_length == 0 || data_length % usize::from(block_align) != 0 {
        return Err(ProviderError::Protocol(
            "WAV data is empty or sample-misaligned".into(),
        ));
    }
    if metadata.get("sample_rate_hz").and_then(Value::as_u64) != Some(u64::from(sample_rate))
        || metadata.get("channels").and_then(Value::as_u64) != Some(u64::from(channels))
    {
        return Err(ProviderError::Protocol(
            "WAV format disagrees with response metadata".into(),
        ));
    }
    Ok(())
}

fn response_result(value: &Value) -> Result<&Value, ProviderError> {
    if value.get("kind").and_then(Value::as_str) != Some("response") {
        return Err(ProviderError::Protocol(
            "expected synthesis response".into(),
        ));
    }
    match (value.get("result"), value.get("error")) {
        (Some(result), None) if result.is_object() => Ok(result),
        (Some(_), None) => Err(ProviderError::Protocol(
            "response result must be an object".into(),
        )),
        (None, Some(error)) => Err(remote_error(error)),
        _ => Err(ProviderError::Protocol(
            "response must contain exactly one of result or error".into(),
        )),
    }
}

/// A validated event envelope's name (v1 §6).
fn event_name(value: &Value) -> Result<&str, ProviderError> {
    let event = value.get("event").and_then(Value::as_str).ok_or_else(|| {
        ProviderError::Protocol("provider event omitted a string event name".into())
    })?;
    if event.is_empty()
        || event.len() > 128
        || event.chars().any(char::is_control)
        || !value.get("params").is_some_and(Value::is_object)
    {
        return Err(ProviderError::Protocol(
            "provider event envelope is malformed".into(),
        ));
    }
    Ok(event)
}

fn playback_error(error: ProviderError) -> PlaybackError {
    PlaybackError::Backend(playback_error_string(&error))
}
fn playback_error_string(error: &ProviderError) -> String {
    error
        .to_string()
        .replace(['\r', '\n'], " ")
        .chars()
        .take(1024)
        .collect()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    use super::*;
    use crate::{
        playback::BackendCompletion,
        test_support::{WAIT, engine_turn},
    };

    #[test]
    fn request_options_overlay_configured_defaults_without_mutating_them() {
        let configured = Map::from_iter([
            ("voice".into(), json!("coral")),
            ("speed".into(), json!(1.0)),
        ]);
        let effective =
            merge_utterance_options(&configured, Map::from_iter([("speed".into(), json!(1.25))]));
        assert_eq!(effective["voice"], "coral");
        assert_eq!(effective["speed"], 1.25);
        assert_eq!(configured["speed"], 1.0);
    }

    #[cfg(unix)]
    const FAKE_RUNTIME_PROVIDER: &str = r#"#!__PYTHON__
# A protocol major 2 runtime provider for the worker's tests. The text picks
# the behaviour: "hold..." streams one frame and waits for cancellation,
# "fail" ends with an error, "cancel-audio-after" and "cancel-original-first"
# break the cancellation order. Grants up to two synthesis slots. Mode
# "opus" streams Ogg Opus incrementally, as OpenAI-compatible servers do.
import hashlib, json, os, struct, sys, time

MODE = "__MODE__"

with open(os.path.join(os.path.dirname(__file__), 'starts'), 'a') as output:
    output.write(str(os.getpid()) + '\n')

def read_exact(size):
    data = b''
    while len(data) < size:
        chunk = sys.stdin.buffer.read(size - len(data))
        if not chunk:
            return None
        data += chunk
    return data

def read_hello():
    header = read_exact(12)
    assert header[:4] == b'UTP1' and header[4] == 1
    return json.loads(read_exact(struct.unpack('>I', header[8:12])[0]))

def read_frame():
    header = read_exact(16)
    if header is None:
        return None
    assert header[:4] == b'UTP2' and header[4] == 1, header
    return json.loads(read_exact(struct.unpack('>I', header[12:16])[0]))

def write(kind, flags, stream, payload):
    sys.stdout.buffer.write(b'UTP2' + bytes([kind, flags, 0, 0]) + struct.pack('>II', stream, len(payload)) + payload)
    sys.stdout.buffer.flush()

def control(value):
    write(1, 0, 0, json.dumps(value, separators=(',', ':')).encode())

def data(stream, payload, flags=0):
    write(2, flags, stream, payload)

pcm = b'\1\0' * 800
wav = (b'RIFF' + struct.pack('<I', 36 + len(pcm)) + b'WAVEfmt ' +
       struct.pack('<IHHIIHH', 16, 1, 1, 8000, 16000, 2, 16) +
       b'data' + struct.pack('<I', len(pcm)) + pcm)
opus = bytes.fromhex('__OPUS__')
DELIVERY = 'incremental' if MODE == 'opus' else MODE
audio_format = ('audio/wav;codec=pcm_s16le' if MODE == 'complete'
                else 'audio/ogg;codecs=opus' if MODE == 'opus' else 'audio/pcm;codec=pcm_s16le')

hello = read_hello()
fixed_schema = {'$schema':'https://json-schema.org/draft/2020-12/schema','type':'object','additionalProperties':False,'properties':{}}
version = 1 if MODE == 'v1' else 2
payload = json.dumps({'kind': 'response', 'id': hello['id'], 'result': {
    'protocol': 'utterpipe.tts', 'version': version, 'framing': 'UTP%d' % version,
    'provider': {'slug': 'fake', 'name': 'Runtime Fake', 'vendor': 'Tests', 'version': '0.1.0'},
    'capabilities': ['synthesis', 'synthesis.cancel'],
    'audio_deliveries': [{'mode':'complete','format':'audio/wav;codec=pcm_s16le'},
                         {'mode':'incremental','format':'audio/pcm;codec=pcm_s16le'},
                         {'mode':'incremental','format':'audio/ogg;codecs=opus'}],
    'utterance_schema_profile':'utterpipe.utterance-options/1',
    'provider_options_schema':fixed_schema, 'management_options_schema':fixed_schema,
    'catalogs':[], 'import_kinds':[],
    'extensions': [], 'required_extensions': [], 'max_slots': {'synthesis': 2}
}}, separators=(',', ':')).encode()
sys.stdout.buffer.write(b'UTP1' + bytes([1, 0, 0, 0]) + struct.pack('>I', len(payload)) + payload)
sys.stdout.buffer.flush()

next_stream = 1
held = {}
while True:
    message = read_frame()
    if message is None:
        break
    if message['kind'] == 'event':
        continue
    method, request_id = message['method'], message['id']
    if method == 'session.initialize':
        utterance_schema = {'$schema':'https://json-schema.org/draft/2020-12/schema',
                            'type':'object','additionalProperties':False,
                            'maxProperties':64,'properties':{}}
        canonical = json.dumps(utterance_schema, sort_keys=True, separators=(',', ':')).encode()
        control({'kind': 'response', 'id': request_id, 'result': {
            'ready': True, 'audio_deliveries': [{'mode': DELIVERY, 'format': audio_format}],
            'utterance_options_schema': utterance_schema,
            'utterance_options_schema_digest': 'sha256:' + hashlib.sha256(canonical).hexdigest(),
            'slots': {'synthesis': min(2, message['params']['slots']['synthesis'])}
        }})
    elif method == 'synthesis.start':
        text = message['params']['text']
        if text == 'fail':
            control({'kind': 'response', 'id': request_id, 'error': {'code': 'synthesis_failed', 'message': 'no'}})
            continue
        stream, next_stream = next_stream, next_stream + 2
        content = {'type': 'audio', 'mode': DELIVERY, 'format': audio_format}
        if MODE != 'opus':
            content.update({'sample_rate_hz': 8000, 'channels': 1})
        if MODE == 'complete':
            content['byte_length'] = len(wav)
        control({'kind': 'event', 'event': 'stream.open', 'params': {
            'stream': stream, 'request_id': request_id, 'content': content}})
        body = wav if MODE == 'complete' else opus if MODE == 'opus' else pcm
        if text == 'fail-late':
            # Audio enough to start playing, then the engine fails.
            data(stream, body[:len(body) * 3 // 4])
            time.sleep(0.5)
            data(stream, b'', 2)
            control({'kind': 'response', 'id': request_id, 'error': {'code': 'synthesis_failed', 'message': 'broke'}})
            continue
        if text.startswith('hold') or text.startswith('cancel'):
            data(stream, body[:401])
            held[request_id] = (stream, text, body[401:])
            continue
        data(stream, body[:401])
        data(stream, body[401:], 1)
        control({'kind': 'response', 'id': request_id, 'result': {'audio': {'stream': stream}}})
    elif method == 'synthesis.cancel':
        target = message['params']['request_id']
        if target not in held:
            control({'kind': 'response', 'id': request_id, 'result': {'accepted': False}})
            continue
        stream, text, rest = held.pop(target)
        if text == 'cancel-original-first':
            data(stream, rest, 1)
            control({'kind': 'response', 'id': target, 'result': {'audio': {'stream': stream}}})
            control({'kind': 'response', 'id': request_id, 'result': {'accepted': True}})
        elif text == 'cancel-audio-after':
            control({'kind': 'response', 'id': request_id, 'result': {'accepted': True}})
            data(stream, rest)
        else:
            data(stream, b'', 2)
            control({'kind': 'response', 'id': request_id, 'result': {'accepted': True}})
            control({'kind': 'response', 'id': target, 'error': {'code': 'cancelled', 'message': 'cancelled'}})
    elif method == 'session.shutdown':
        for target, (stream, _, _) in held.items():
            data(stream, b'', 2)
            control({'kind': 'response', 'id': target, 'error': {'code': 'cancelled', 'message': 'shutdown'}})
        control({'kind': 'response', 'id': request_id, 'result': {'accepted': True}})
        break
    else:
        raise AssertionError('unexpected method: ' + method)
"#;

    fn pcm_wav() -> Vec<u8> {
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

    #[test]
    fn complete_wav_must_be_consistent_pcm16_and_match_metadata() {
        let wav = pcm_wav();
        let metadata = json!({"sample_rate_hz":8000, "channels":1});
        validate_pcm_wav(&wav, &metadata).unwrap();

        let mut compressed = wav.clone();
        compressed[20..22].copy_from_slice(&3_u16.to_le_bytes());
        assert!(validate_pcm_wav(&compressed, &metadata).is_err());
        assert!(validate_pcm_wav(&wav, &json!({"sample_rate_hz":24000, "channels":1})).is_err());

        let mut trailing = wav.clone();
        trailing.extend_from_slice(&[0]);
        trailing[4..8].copy_from_slice(&39_u32.to_le_bytes());
        assert!(validate_pcm_wav(&trailing, &metadata).is_err());

        let mut missing_padding = wav;
        missing_padding[40..44].copy_from_slice(&1_u32.to_le_bytes());
        missing_padding.truncate(45);
        missing_padding[4..8].copy_from_slice(&37_u32.to_le_bytes());
        assert!(validate_pcm_wav(&missing_padding, &metadata).is_err());
    }

    #[test]
    fn stream_content_must_match_the_selected_delivery() {
        let delivery = |mode, format: &str| AudioDelivery {
            mode,
            format: format.into(),
        };
        let pcm = delivery(DeliveryMode::Incremental, PCM_FORMAT);
        let content = json!({"type":"audio","mode":"incremental","format":PCM_FORMAT,
                             "sample_rate_hz":24000,"channels":1});
        assert!(matches!(open_sink(&content, &pcm, 0), Ok(Sink::Pcm(_))));
        let mut sized = content.clone();
        sized["byte_length"] = json!(10);
        assert!(
            open_sink(&sized, &pcm, 0).is_err(),
            "incremental with a length"
        );
        let mut wrong = content.clone();
        wrong["mode"] = json!("complete");
        assert!(open_sink(&wrong, &pcm, 0).is_err(), "mode mismatch");

        let mp3 = delivery(DeliveryMode::Complete, "audio/mpeg");
        let encoded =
            json!({"type":"audio","mode":"complete","format":"audio/mpeg","byte_length":3});
        assert!(matches!(
            open_sink(&encoded, &mp3, 0),
            Ok(Sink::Complete { .. })
        ));
        let mut described = encoded.clone();
        described["sample_rate_hz"] = json!(24000);
        assert!(
            open_sink(&described, &mp3, 0).is_err(),
            "encoded audio describes itself"
        );
        let mut unsized_ = encoded;
        unsized_.as_object_mut().unwrap().remove("byte_length");
        assert!(
            open_sink(&unsized_, &mp3, 0).is_err(),
            "complete without a length"
        );
    }

    #[test]
    fn pcm_feeds_carry_split_samples_and_require_whole_ones() {
        let mut feed = PcmFeed::with_format(8_000, 2);
        feed.push(&[1, 2, 3], 0).unwrap();
        assert_eq!(feed.pending_bytes, 0, "a partial frame waits");
        feed.push(&[4, 5], 0).unwrap();
        assert_eq!(feed.pending_bytes, 4);
        assert!(feed.finish().is_err(), "ends inside a frame");
        feed.push(&[6, 7, 8], 0).unwrap();
        feed.finish().unwrap();
        assert_eq!(feed.total_bytes, 8);
        assert!(PcmFeed::with_format(8_000, 1).finish().is_err(), "no audio");
    }

    #[test]
    fn responses_keep_remote_errors_and_reject_malformed_ones() {
        let error = json!({"kind":"response","id":"synth",
                           "error":{"code":"assets_missing","message":"prepare the selected model"}});
        assert!(matches!(
            response_result(&error),
            Err(ProviderError::Remote { code, .. }) if code == "assets_missing"
        ));
        let both = json!({"kind":"response","id":"synth","result":{},
                          "error":{"code":"internal","message":"bad"}});
        assert!(matches!(
            response_result(&both),
            Err(ProviderError::Protocol(_))
        ));
        let scalar = json!({"kind":"response","id":"synth","result":true});
        assert!(matches!(
            response_result(&scalar),
            Err(ProviderError::Protocol(_))
        ));
    }

    /// Drives the worker by hand until `done` holds.
    #[cfg(unix)]
    fn drive(worker: &mut Worker, done: impl Fn(&Worker) -> bool) -> Result<(), ProviderError> {
        let deadline = Instant::now() + WAIT;
        while !done(worker) {
            assert!(Instant::now() < deadline, "worker made no progress");
            step(worker)?;
        }
        Ok(())
    }

    /// One round of the worker's loop.
    #[cfg(unix)]
    fn step(worker: &mut Worker) -> Result<(), ProviderError> {
        worker.dispatch();
        let Some(client) = worker.client.as_ref() else {
            return Ok(());
        };
        match client.frames.recv_timeout(Duration::from_millis(20)) {
            Ok(frame) => worker.frame(frame?),
            Err(_) => worker.pump(),
        }
    }

    /// Drives the worker until the speech has ended, and says how.
    #[cfg(unix)]
    fn end_of(worker: &mut Worker, probe: &crate::playback::NotifierProbe) -> BackendCompletion {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(outcome) = probe.outcome() {
                return outcome;
            }
            assert!(Instant::now() < deadline, "the speech never ended");
            step(worker).unwrap();
        }
    }

    #[cfg(unix)]
    fn speak(worker: &mut Worker, text: &str) -> (Uuid, crate::playback::NotifierProbe) {
        let id = Uuid::new_v4();
        let (completion, probe) = CompletionNotifier::for_test(id);
        let _ = worker.command(WorkerCommand::Speak {
            text: text.into(),
            utterance_options: Map::new(),
            gain: 0.5,
            target: OutputTarget::Browser(1),
            completion,
        });
        (id, probe)
    }

    #[cfg(unix)]
    fn started_worker(mode: &str) -> Option<(tempfile::TempDir, Worker)> {
        let directory = tempfile::tempdir().unwrap();
        let executable = write_runtime_provider(directory.path(), mode)?;
        let (mut worker, _commands) = runtime_worker(executable, directory.path());
        let initialization = worker.start_client().unwrap();
        assert_eq!(initialization.synthesis_slots, 2);
        Some((directory, worker))
    }

    #[cfg(unix)]
    #[test]
    fn a_v1_only_provider_is_refused() {
        let _turn = engine_turn();
        let directory = tempfile::tempdir().unwrap();
        let Some(executable) = write_runtime_provider(directory.path(), "v1") else {
            return;
        };
        let (mut worker, _commands) = runtime_worker(executable, directory.path());
        assert!(matches!(
            worker.start_client(),
            Err(ProviderError::Protocol(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn complete_and_incremental_speech_reach_playback_and_free_their_slots() {
        let _turn = engine_turn();
        for mode in ["complete", "incremental"] {
            let Some((_directory, mut worker)) = started_worker(mode) else {
                return;
            };
            let (_, probe) = speak(&mut worker, "Hello");
            drive(&mut worker, |worker| {
                worker.queue.is_empty() && worker.active.is_empty()
            })
            .unwrap();
            assert_eq!(
                end_of(&mut worker, &probe),
                BackendCompletion::Completed,
                "{mode}: the speech plays to its end"
            );
            assert!(worker.client.is_some());
            worker.shutdown().unwrap();
        }
    }

    /// A speaker that can't be opened fails only the speech sent to it, with
    /// that reason; the engine keeps running for the next speech.
    #[cfg(unix)]
    #[test]
    fn an_output_that_cant_open_fails_only_its_speech() {
        let _turn = engine_turn();
        for mode in ["complete", "incremental"] {
            let Some((_directory, mut worker)) = started_worker(mode) else {
                return;
            };
            let (completion, probe) = CompletionNotifier::for_test(Uuid::new_v4());
            let _ = worker.command(WorkerCommand::Speak {
                text: "Hello".into(),
                utterance_options: Map::new(),
                gain: 0.5,
                target: OutputTarget::DeviceId("no-such-output".into()),
                completion,
            });
            drive(&mut worker, |worker| {
                worker.queue.is_empty() && worker.active.is_empty()
            })
            .unwrap();
            match end_of(&mut worker, &probe) {
                BackendCompletion::Failed(reason) => assert!(
                    reason.contains("no-such-output") || reason.contains("output"),
                    "{mode}: the reason names the output: {reason}"
                ),
                other => panic!("{mode}: the speech fails: {other:?}"),
            }
            assert!(worker.client.is_some(), "{mode}: the engine keeps running");

            let (_, next) = speak(&mut worker, "Hello again");
            drive(&mut worker, |worker| {
                worker.queue.is_empty() && worker.active.is_empty()
            })
            .unwrap();
            assert_eq!(
                end_of(&mut worker, &next),
                BackendCompletion::Completed,
                "{mode}: the next speech plays"
            );
            worker.shutdown().unwrap();
        }
    }

    /// OpenAI-compatible servers stream Ogg Opus: it plays to its end, and
    /// the finished decoder isn't mistaken for a failed one.
    #[cfg(unix)]
    #[test]
    fn streamed_opus_plays_to_its_end() {
        let _turn = engine_turn();
        let Some((_directory, mut worker)) = started_worker("opus") else {
            return;
        };
        let (_, probe) = speak(&mut worker, "Hello");
        drive(&mut worker, |worker| {
            worker.queue.is_empty() && worker.active.is_empty()
        })
        .unwrap();
        assert_eq!(
            end_of(&mut worker, &probe),
            BackendCompletion::Completed,
            "the speech plays to its end"
        );
        worker.shutdown().unwrap();
    }

    /// An engine failing after its audio started playing ends the speech
    /// as failed, not playing forever.
    #[cfg(unix)]
    #[test]
    fn a_failure_after_playback_started_ends_the_speech_failed() {
        let _turn = engine_turn();
        let Some((_directory, mut worker)) = started_worker("opus") else {
            return;
        };
        let (_, probe) = speak(&mut worker, "fail-late");
        drive(&mut worker, |worker| {
            worker.queue.is_empty() && worker.active.is_empty()
        })
        .unwrap();
        let outcome = end_of(&mut worker, &probe);
        assert!(
            matches!(outcome, BackendCompletion::Failed(_)),
            "it ends failed: {outcome:?}"
        );
        worker.shutdown().unwrap();
    }

    /// Slots bound what runs at once; the rest waits in order, and stopping
    /// one frees its slot for the next.
    #[cfg(unix)]
    #[test]
    fn speech_beyond_the_slots_waits_and_a_stop_frees_a_slot() {
        let _turn = engine_turn();
        let Some((_directory, mut worker)) = started_worker("incremental") else {
            return;
        };
        let (first, first_probe) = speak(&mut worker, "hold-1");
        let (_, _second_probe) = speak(&mut worker, "hold-2");
        let (_, _third_probe) = speak(&mut worker, "hold-3");
        drive(&mut worker, |worker| {
            worker.active.len() == 2 && worker.active.iter().all(|item| item.received > 0)
        })
        .unwrap();
        assert_eq!(worker.queue.len(), 1, "the third waits for a slot");

        worker.stop(first).unwrap();
        assert_eq!(first_probe.outcome(), None, "the stop's answer is its end");
        drive(&mut worker, |worker| {
            worker.queue.is_empty()
                && worker.cancellations.is_empty()
                && worker.active.len() == 2
                && worker.active.iter().all(|item| item.playback_id != first)
        })
        .unwrap();
        // Shutdown ends both held syntheses through the provider.
        worker.shutdown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_remote_error_fails_only_its_speech() {
        let _turn = engine_turn();
        let Some((_directory, mut worker)) = started_worker("complete") else {
            return;
        };
        let (_, failed) = speak(&mut worker, "fail");
        let (_, fine) = speak(&mut worker, "Hello");
        drive(&mut worker, |worker| {
            worker.queue.is_empty() && worker.active.is_empty()
        })
        .unwrap();
        assert!(matches!(
            end_of(&mut worker, &failed),
            BackendCompletion::Failed(_)
        ));
        assert_eq!(end_of(&mut worker, &fine), BackendCompletion::Completed);
        assert!(worker.client.is_some(), "the provider stays up");
        worker.shutdown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_order_violations_are_provider_failures() {
        let _turn = engine_turn();
        for (text, expected) in [
            ("cancel-audio-after", "audio after accepting"),
            ("cancel-original-first", "after the synthesis terminal"),
        ] {
            let Some((_directory, mut worker)) = started_worker("incremental") else {
                return;
            };
            let (id, _probe) = speak(&mut worker, text);
            drive(&mut worker, |worker| {
                worker.active.first().is_some_and(|item| item.received > 0)
            })
            .unwrap();
            worker.stop(id).unwrap();
            let error = drive(&mut worker, |_| false).unwrap_err();
            assert!(error.to_string().contains(expected), "{text}: {error}");
            worker.client.take().unwrap().terminate();
        }
    }

    #[cfg(unix)]
    #[test]
    fn queued_speech_stops_quietly_and_shutdown_fails_the_rest() {
        let _turn = engine_turn();
        let directory = tempfile::tempdir().unwrap();
        let Some(executable) = write_runtime_provider(directory.path(), "complete") else {
            return;
        };
        let (mut worker, _commands) = runtime_worker(executable, directory.path());
        let (first, first_probe) = speak(&mut worker, "Hello");
        let (_, second_probe) = speak(&mut worker, "Hello");
        assert_eq!(worker.queue.len(), 2);
        worker.stop(first).unwrap();
        assert_eq!(worker.queue.len(), 1);
        assert_eq!(first_probe.outcome(), None, "no second terminal event");
        worker.shutdown().unwrap();
        assert!(matches!(
            second_probe.outcome(),
            Some(BackendCompletion::Failed(_))
        ));
    }

    #[cfg(unix)]
    fn python_interpreter() -> Option<&'static str> {
        [
            "/usr/bin/python3",
            "/usr/local/bin/python3",
            "/opt/homebrew/bin/python3",
        ]
        .into_iter()
        .find(|path| Path::new(path).is_file())
    }

    #[cfg(unix)]
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[cfg(unix)]
    fn write_runtime_provider(directory: &Path, mode: &str) -> Option<PathBuf> {
        let interpreter = python_interpreter()?;
        let executable = directory.join(format!("utterpipe-runtime-{mode}"));
        let source = FAKE_RUNTIME_PROVIDER
            .replace("__PYTHON__", interpreter)
            .replace("__MODE__", mode)
            .replace(
                "__OPUS__",
                &hex(include_bytes!("../../tests/fixtures/tone.opus")),
            );
        fs::write(&executable, source).unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&executable, permissions).unwrap();
        Some(executable)
    }

    #[cfg(unix)]
    fn runtime_tts() -> TtsConfig {
        TtsConfig {
            enabled: true,
            provider: crate::config::TtsProvider::Utterpipe(crate::config::UtterPipeTtsConfig {
                provider: "fake".into(),
                audio_deliveries: Vec::new(),
                provider_environment: Vec::new(),
                provider_options: toml::Table::new(),
                utterance_options: toml::Table::new(),
                agent_utterance_options: Vec::new(),
            }),
            maximum_characters: 1_000,
        }
    }

    #[cfg(unix)]
    fn runtime_worker(executable: PathBuf, directory: &Path) -> (Worker, Sender<WorkerCommand>) {
        let (commands, receiver) = crossbeam_channel::bounded(4);
        (
            Worker::new(
                WorkerLocation {
                    slug: "fake".into(),
                    executable,
                    data: directory.join("data"),
                    cache: directory.join("cache"),
                },
                runtime_tts(),
                30,
                receiver,
                RodioAudio::new().unwrap(),
            ),
            commands,
        )
    }

    #[cfg(unix)]
    #[test]
    fn fake_runtime_allows_exactly_one_process_restart() {
        let _turn = engine_turn();
        let directory = tempfile::tempdir().unwrap();
        let Some(executable) = write_runtime_provider(directory.path(), "complete") else {
            return;
        };
        let (mut worker, _commands) = runtime_worker(executable, directory.path());
        worker.start_client().unwrap();
        assert!(!worker.restart_used);

        let mut first = worker.client.take().unwrap();
        first.terminate();
        worker.ensure_client_for_speech().unwrap();
        assert!(worker.restart_used);
        assert_eq!(
            fs::read_to_string(directory.path().join("starts"))
                .unwrap()
                .lines()
                .count(),
            2
        );

        let mut second = worker.client.take().unwrap();
        second.terminate();
        assert!(worker.ensure_client_for_speech().is_err());
        assert_eq!(
            fs::read_to_string(directory.path().join("starts"))
                .unwrap()
                .lines()
                .count(),
            2,
            "restart budget spawned a third provider"
        );
    }
}
