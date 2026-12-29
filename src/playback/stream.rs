//! The device stream engine: one continuous audio stream per
//! browser device, encoded once and fanned out to every connection.
//!
//! A browser device is a rodio mixer, like a sound card's, so players, gain
//! balancing and completion work exactly as for the server's own outputs.
//! Instead of a sound card, a pacing thread pulls the mix in real time, one
//! 20 ms frame at a time, and encodes it with Opus (16 kHz mono, 20 kbps VBR,
//! DTX, voice). Each packet goes to every subscriber through one broadcast
//! channel, so a device's cost doesn't grow with its connections (iOS opens
//! two). Silence costs nothing: after a short tail of true silence (nothing
//! playing) no packets are sent at all, not even DTX comfort-noise updates,
//! so the browser has nothing to acknowledge either; and nothing is encoded
//! while nobody is subscribed.

use std::{
    collections::HashMap,
    num::NonZero,
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use opusic_sys as ffi;
use rodio::mixer::{Mixer, MixerSource};
use tokio::sync::broadcast;

use super::PlaybackError;

/// The stream's sample rate. Opus accepts 8, 12, 16, 24 or 48 kHz.
pub const STREAM_SAMPLE_RATE: u32 = 16_000;
/// Opus target bitrate for speech.
pub const STREAM_BITRATE: i32 = 20_000;
const FRAME: Duration = Duration::from_millis(20);
const FRAME_SAMPLES: usize = (STREAM_SAMPLE_RATE / 50) as usize;
/// RTP carries Opus timestamps on a 48 kHz clock whatever the input rate.
pub const RTP_TICKS_PER_FRAME: u32 = 960;
/// Frames this short carry no audio (DTX); they aren't sent.
const DTX_FRAME_BYTES: usize = 2;
/// After this many all-zero frames (nothing playing), nothing is sent: the
/// tail lets the decoder settle after speech.
const QUIET_FRAMES_BEFORE_IDLE: u32 = 25;
/// Packets a slow subscriber may fall behind before it skips ahead.
const SUBSCRIBER_BACKLOG: usize = 64;
/// If the pacing thread falls this far behind, it resynchronises rather
/// than bursting to catch up.
const MAXIMUM_LAG: Duration = Duration::from_millis(200);

/// One encoded 20 ms frame.
#[derive(Clone, Debug)]
pub struct Packet {
    /// On the 48 kHz RTP clock; frames skipped by DTX still advance it.
    pub timestamp: u64,
    pub payload: Arc<[u8]>,
}

/// What a device's listening page last said about itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageState {
    /// Playing, or ready to: what a fresh connection assumes.
    #[default]
    Ready,
    /// The browser refused or stopped playback; someone has to tap.
    NeedsTap,
    /// Paused on purpose, from the page or the lock screen.
    Paused,
}

/// Every browser device's stream, started on first use.
#[derive(Clone, Default)]
pub struct DeviceStreams {
    streams: Arc<Mutex<HashMap<i64, Arc<DeviceStream>>>>,
    captures: Arc<Mutex<HashMap<i64, Capture>>>,
}

impl DeviceStreams {
    /// The device's mixer, for players to play into.
    pub fn mixer(&self, device: i64) -> Result<Mixer, PlaybackError> {
        Ok(self.stream(device)?.mixer.clone())
    }

    /// Receive the device's packets. The device counts as listening while
    /// any subscription is open.
    pub fn subscribe(&self, device: i64) -> Result<broadcast::Receiver<Packet>, PlaybackError> {
        let stream = self.stream(device)?;
        // A new connection starts from a fresh page.
        *stream
            .page
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = PageReport::default();
        stream.quiet.store(false, Ordering::Relaxed);
        Ok(stream.packets.subscribe())
    }

    /// Connected, and the page says it can play: agents may send to it.
    pub fn is_listening(&self, device: i64) -> bool {
        self.lock().get(&device).is_some_and(|stream| {
            stream.is_connected() && stream.page_report().state == PageState::Ready
        })
    }

    /// Whether a connection is open and heard lately, whatever the page
    /// reports.
    pub fn is_connected(&self, device: i64) -> bool {
        self.lock()
            .get(&device)
            .is_some_and(|stream| stream.is_connected())
    }

    /// Whether the device's open connections have all gone quiet.
    pub fn set_quiet(&self, device: i64, quiet: bool) {
        if let Some(stream) = self.lock().get(&device) {
            stream.quiet.store(quiet, Ordering::Relaxed);
        }
    }

    /// Record what the device's page reports about itself.
    pub fn set_page_report(&self, device: i64, report: PageReport) {
        if let Some(stream) = self.lock().get(&device) {
            *stream
                .page
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = report;
        }
    }

    pub fn set_browser(&self, device: i64, browser: Option<String>) {
        if let Some(stream) = self.lock().get(&device) {
            stream
                .client
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .browser = browser;
        }
    }

    pub fn set_route(&self, device: i64, route: Option<&'static str>) {
        if let Some(stream) = self.lock().get(&device) {
            stream
                .client
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .route = route;
        }
    }

    pub fn client_info(&self, device: i64) -> ClientInfo {
        self.lock()
            .get(&device)
            .map(|stream| {
                stream
                    .client
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
            })
            .unwrap_or_default()
    }

    pub fn page_report(&self, device: i64) -> Option<PageReport> {
        self.lock().get(&device).map(|stream| stream.page_report())
    }

    /// Stop a removed device's stream; its subscriptions end.
    pub fn remove(&self, device: i64) {
        self.lock().remove(&device);
    }

    /// Frames encoded so far, for tests and diagnostics.
    pub fn encoded_frames(&self, device: i64) -> u64 {
        self.lock()
            .get(&device)
            .map_or(0, |stream| stream.encoded.load(Ordering::Relaxed))
    }

    /// Start recording what's played to capture `id`, for a page to play
    /// itself (a Sounds preview).
    pub fn start_capture(&self, id: i64) -> Result<(), PlaybackError> {
        let capture = Capture::start(id)?;
        self.captures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, capture);
        Ok(())
    }

    /// The capture is still recording.
    pub fn has_capture(&self, id: i64) -> bool {
        self.captures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(&id)
    }

    /// The capture's mixer, for players to play into.
    pub fn capture_mixer(&self, id: i64) -> Result<Mixer, PlaybackError> {
        self.captures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&id)
            .map(|capture| capture.mixer.clone())
            .ok_or_else(|| PlaybackError::OutputUnavailable("the preview has ended".into()))
    }

    /// Stop the capture and take what it recorded: mono samples at
    /// [`CAPTURE_SAMPLE_RATE`], silence trimmed from both ends.
    pub fn finish_capture(&self, id: i64) -> Vec<f32> {
        let Some(capture) = self
            .captures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id)
        else {
            return Vec::new();
        };
        capture.stop.store(true, Ordering::Relaxed);
        let mut samples = std::mem::take(
            &mut *capture
                .samples
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let audible = |sample: &f32| sample.abs() > 1.0 / 4096.0;
        let end = samples
            .iter()
            .rposition(audible)
            .map_or(0, |index| index + 1);
        samples.truncate(end);
        let start = samples.iter().position(audible).unwrap_or(0);
        samples.drain(..start);
        samples
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Arc<DeviceStream>>> {
        self.streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stream(&self, device: i64) -> Result<Arc<DeviceStream>, PlaybackError> {
        let mut streams = self.lock();
        if let Some(stream) = streams.get(&device) {
            return Ok(stream.clone());
        }
        let stream = Arc::new(DeviceStream::start(device)?);
        streams.insert(device, stream.clone());
        Ok(stream)
    }
}

/// The page's own report: its state and its audio output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageReport {
    pub state: PageState,
    /// The output name where the browser revealed it, else `None`
    /// ("System default").
    pub output: Option<String>,
}

/// What the server knows about a device's browser connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientInfo {
    /// "Safari on iOS", from the last offer's User-Agent (display only).
    pub browser: Option<String>,
    /// The route the audio takes now: "udp", or "tcp" (the backup route).
    pub route: Option<&'static str>,
}

struct DeviceStream {
    mixer: Mixer,
    page: Mutex<PageReport>,
    client: Mutex<ClientInfo>,
    packets: broadcast::Sender<Packet>,
    /// Its connections are open but none has been heard lately.
    quiet: AtomicBool,
    encoded: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl DeviceStream {
    fn is_connected(&self) -> bool {
        self.packets.receiver_count() > 0 && !self.quiet.load(Ordering::Relaxed)
    }

    fn start(device: i64) -> Result<Self, PlaybackError> {
        let rate = NonZero::new(STREAM_SAMPLE_RATE).expect("non-zero rate");
        let (mixer, source) = rodio::mixer::mixer(NonZero::<u16>::MIN, rate);
        let encoder = Encoder::new()?;
        let (packets, _) = broadcast::channel(SUBSCRIBER_BACKLOG);
        let encoded = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let pacer = Pacer {
            source,
            encoder,
            packets: packets.clone(),
            encoded: encoded.clone(),
            stop: stop.clone(),
        };
        thread::Builder::new()
            .name(format!("agent-speak-device-{device}"))
            .spawn(move || pacer.run())
            .map_err(|error| PlaybackError::Backend(error.to_string()))?;
        Ok(Self {
            mixer,
            page: Mutex::default(),
            client: Mutex::default(),
            packets,
            quiet: AtomicBool::new(false),
            encoded,
            stop,
        })
    }
}

impl DeviceStream {
    fn page_report(&self) -> PageReport {
        self.page
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Drop for DeviceStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Mono samples as a 16-bit PCM WAV file.
pub fn pcm_wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1_u16.to_le_bytes()); // mono
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav
}

/// Previews are recorded at this rate, mono.
pub const CAPTURE_SAMPLE_RATE: u32 = 24_000;
/// The longest preview recorded.
const CAPTURE_LIMIT: Duration = Duration::from_secs(120);

/// Records what's played into it, in real time (streamed speech arrives
/// as it's made, and plays silence while it waits).
struct Capture {
    mixer: Mixer,
    samples: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
}

impl Capture {
    fn start(id: i64) -> Result<Self, PlaybackError> {
        let rate = NonZero::new(CAPTURE_SAMPLE_RATE).expect("non-zero rate");
        let (mixer, mut source) = rodio::mixer::mixer(NonZero::<u16>::MIN, rate);
        let samples = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (kept, stopped) = (samples.clone(), stop.clone());
        let per_frame = (CAPTURE_SAMPLE_RATE / 50) as usize;
        let limit = CAPTURE_SAMPLE_RATE as usize * CAPTURE_LIMIT.as_secs() as usize;
        thread::Builder::new()
            .name(format!("agent-speak-preview-{id}"))
            .spawn(move || {
                let mut next = Instant::now();
                let mut frame = Vec::with_capacity(per_frame);
                while !stopped.load(Ordering::Relaxed) {
                    frame.clear();
                    frame.extend((0..per_frame).map(|_| source.next().unwrap_or(0.0)));
                    let mut all = kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if all.len() >= limit {
                        break;
                    }
                    all.extend_from_slice(&frame);
                    drop(all);
                    next += FRAME;
                    let now = Instant::now();
                    if now > next + MAXIMUM_LAG {
                        next = now;
                    } else if next > now {
                        thread::sleep(next - now);
                    }
                }
            })
            .map_err(|error| PlaybackError::Backend(error.to_string()))?;
        Ok(Self {
            mixer,
            samples,
            stop,
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Pacer {
    source: MixerSource,
    encoder: Encoder,
    packets: broadcast::Sender<Packet>,
    encoded: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Pacer {
    fn run(mut self) {
        let mut frame = [0.0f32; FRAME_SAMPLES];
        let mut output = [0u8; 1_276];
        let mut timestamp = 0u64;
        let mut quiet_frames = QUIET_FRAMES_BEFORE_IDLE;
        let mut next = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            // Always pull, so players advance in real time and complete
            // whether or not anyone is listening.
            for sample in &mut frame {
                *sample = self.source.next().unwrap_or(0.0).clamp(-1.0, 1.0);
            }
            if frame.iter().all(|sample| *sample == 0.0) {
                quiet_frames = quiet_frames.saturating_add(1);
            } else {
                quiet_frames = 0;
            }
            let idle = quiet_frames > QUIET_FRAMES_BEFORE_IDLE;
            if self.packets.receiver_count() > 0 {
                match self.encoder.encode(&frame, &mut output) {
                    Ok(length) => {
                        self.encoded.fetch_add(1, Ordering::Relaxed);
                        // Still encoded while idle, so the encoder's state
                        // follows the stream; just not sent.
                        if length > DTX_FRAME_BYTES && !idle {
                            let _ = self.packets.send(Packet {
                                timestamp,
                                payload: Arc::from(&output[..length]),
                            });
                        }
                    }
                    Err(error) => tracing::warn!(%error, "device stream frame not encoded"),
                }
            }
            timestamp += u64::from(RTP_TICKS_PER_FRAME);
            next += FRAME;
            let now = Instant::now();
            if now > next + MAXIMUM_LAG {
                next = now;
            } else if next > now {
                thread::sleep(next - now);
            }
        }
    }
}

/// A libopus encoder, used only on its pacing thread.
struct Encoder(NonNull<ffi::OpusEncoder>);

// The encoder state is plain memory owned by this value and only ever used
// from one thread at a time (moved into the pacing thread).
unsafe impl Send for Encoder {}

impl Encoder {
    fn new() -> Result<Self, PlaybackError> {
        let mut error = 0;
        // SAFETY: valid rate, channel count and application constant; libopus
        // reports failure through `error` and a null pointer.
        let state = unsafe {
            ffi::opus_encoder_create(
                STREAM_SAMPLE_RATE as i32,
                1,
                ffi::OPUS_APPLICATION_VOIP,
                &mut error,
            )
        };
        let state = NonNull::new(state)
            .filter(|_| error == ffi::OPUS_OK)
            .ok_or_else(|| PlaybackError::Backend(format!("Opus encoder not created ({error})")))?;
        let encoder = Self(state);
        for (request, value) in [
            (ffi::OPUS_SET_BITRATE_REQUEST, STREAM_BITRATE),
            (ffi::OPUS_SET_VBR_REQUEST, 1),
            (ffi::OPUS_SET_DTX_REQUEST, 1),
            (ffi::OPUS_SET_SIGNAL_REQUEST, ffi::OPUS_SIGNAL_VOICE),
        ] {
            // SAFETY: each request takes one `opus_int32` argument.
            let result = unsafe { ffi::opus_encoder_ctl(encoder.0.as_ptr(), request, value) };
            if result != ffi::OPUS_OK {
                return Err(PlaybackError::Backend(format!(
                    "Opus encoder setting {request} refused ({result})"
                )));
            }
        }
        Ok(encoder)
    }

    fn encode(&mut self, frame: &[f32; FRAME_SAMPLES], output: &mut [u8]) -> Result<usize, String> {
        // SAFETY: `frame` holds exactly one frame of mono samples and
        // `output` is writable for its whole length.
        let length = unsafe {
            ffi::opus_encode_float(
                self.0.as_ptr(),
                frame.as_ptr(),
                FRAME_SAMPLES as i32,
                output.as_mut_ptr(),
                output.len() as i32,
            )
        };
        usize::try_from(length).map_err(|_| format!("libopus error {length}"))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: created by `opus_encoder_create` and destroyed once.
        unsafe { ffi::opus_encoder_destroy(self.0.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use rodio::{Player, buffer::SamplesBuffer};

    use super::*;
    use crate::test_support::WAIT;

    /// Decode packets back to samples, filling DTX gaps with silence.
    fn decode(packets: &[Packet]) -> Vec<f32> {
        let mut error = 0;
        // SAFETY: as for the encoder.
        let decoder = unsafe { ffi::opus_decoder_create(STREAM_SAMPLE_RATE as i32, 1, &mut error) };
        assert!(!decoder.is_null() && error == ffi::OPUS_OK);
        let mut samples = Vec::new();
        let mut expected = packets.first().map_or(0, |packet| packet.timestamp);
        for packet in packets {
            while expected < packet.timestamp {
                samples.extend([0.0; FRAME_SAMPLES]);
                expected += u64::from(RTP_TICKS_PER_FRAME);
            }
            let mut frame = [0.0f32; FRAME_SAMPLES];
            // SAFETY: the payload and frame buffers are valid for their lengths.
            let decoded = unsafe {
                ffi::opus_decode_float(
                    decoder,
                    packet.payload.as_ptr(),
                    packet.payload.len() as i32,
                    frame.as_mut_ptr(),
                    FRAME_SAMPLES as i32,
                    0,
                )
            };
            assert_eq!(decoded, FRAME_SAMPLES as i32);
            samples.extend(frame);
            expected += u64::from(RTP_TICKS_PER_FRAME);
        }
        // SAFETY: created above, destroyed once.
        unsafe { ffi::opus_decoder_destroy(decoder) };
        samples
    }

    fn tone(hz: f32, seconds: f32, rate: u32) -> SamplesBuffer {
        let count = (seconds * rate as f32) as usize;
        let samples: Vec<f32> = (0..count)
            .map(|index| (index as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5)
            .collect();
        SamplesBuffer::new(NonZero::<u16>::MIN, NonZero::new(rate).unwrap(), samples)
    }

    async fn collect(
        receiver: &mut broadcast::Receiver<Packet>,
        for_how_long: Duration,
    ) -> Vec<Packet> {
        let mut packets = Vec::new();
        let deadline = tokio::time::Instant::now() + for_how_long;
        while let Ok(Ok(packet)) = tokio::time::timeout_at(deadline, receiver.recv()).await {
            packets.push(packet);
        }
        packets
    }

    /// Packets until they cover `length` of audio: a tone's frames all
    /// arrive, however slowly the machine encodes them.
    async fn collect_span(
        receiver: &mut broadcast::Receiver<Packet>,
        length: Duration,
    ) -> Vec<Packet> {
        let frames = length.as_millis() as u64 / 20;
        let mut packets: Vec<Packet> = Vec::new();
        let deadline = tokio::time::Instant::now() + WAIT;
        while packets.len() < 2
            || packets[packets.len() - 1].timestamp - packets[0].timestamp
                < (frames - 1) * u64::from(RTP_TICKS_PER_FRAME)
        {
            let packet = tokio::time::timeout_at(deadline, receiver.recv())
                .await
                .expect("the tone never fully arrived")
                .unwrap();
            packets.push(packet);
        }
        packets
    }

    /// A preview records what's played into it, with the silence around
    /// it trimmed, and it comes out as a WAV file a browser plays.
    #[test]
    fn a_preview_records_what_plays_into_it() {
        let streams = DeviceStreams::default();
        streams.start_capture(-5).unwrap();
        assert!(streams.has_capture(-5));
        let player = Player::connect_new(&streams.capture_mixer(-5).unwrap());
        player.append(tone(440.0, 0.3, 44_100));
        let deadline = Instant::now() + WAIT;
        while !player.empty() {
            assert!(Instant::now() < deadline, "the tone never played");
            thread::sleep(Duration::from_millis(20));
        }
        let samples = streams.finish_capture(-5);
        assert!(!streams.has_capture(-5));
        let heard = samples.len() as f32 / CAPTURE_SAMPLE_RATE as f32;
        assert!((0.25..0.35).contains(&heard), "about 0.3 s, got {heard} s");
        assert!(samples[0].abs() > 1.0 / 4096.0, "leading silence trimmed");
        let wav = pcm_wav(&samples, CAPTURE_SAMPLE_RATE);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav.len(), 44 + samples.len() * 2);
    }

    #[tokio::test]
    async fn a_tone_comes_out_encoded_at_its_length_and_pitch() {
        let streams = DeviceStreams::default();
        let mut receiver = streams.subscribe(7).unwrap();
        assert!(streams.is_listening(7));
        // A 44.1 kHz source is converted to the stream's rate on the way in.
        let player = Player::connect_new(&streams.mixer(7).unwrap());
        player.append(tone(440.0, 0.5, 44_100));
        let packets = collect_span(&mut receiver, Duration::from_millis(500)).await;

        let samples = decode(&packets);
        let loud: Vec<f32> = samples
            .iter()
            .copied()
            .filter(|sample| sample.abs() > 0.05)
            .collect();
        let heard = loud.len() as f32 / STREAM_SAMPLE_RATE as f32;
        assert!(
            (0.4..0.6).contains(&heard),
            "about half a second of tone, got {heard} s"
        );

        // Count rising zero crossings over the loud part: ~440 per second.
        let start = samples
            .iter()
            .position(|sample| sample.abs() > 0.05)
            .unwrap();
        let window = &samples[start + 800..start + 800 + 4_000];
        let crossings = window
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count() as f32;
        let pitch = crossings / (window.len() as f32 / STREAM_SAMPLE_RATE as f32);
        assert!((pitch - 440.0).abs() < 15.0, "pitch {pitch} Hz");

        // Timestamps advance by one 20 ms frame on the 48 kHz clock.
        for pair in packets.windows(2) {
            let step = pair[1].timestamp - pair[0].timestamp;
            assert_eq!(step % u64::from(RTP_TICKS_PER_FRAME), 0);
        }
    }

    #[tokio::test]
    async fn each_frame_is_encoded_once_however_many_connections() {
        let streams = DeviceStreams::default();
        let mut receivers: Vec<_> = (0..3).map(|_| streams.subscribe(1).unwrap()).collect();
        let started = std::time::Instant::now();
        let player = Player::connect_new(&streams.mixer(1).unwrap());
        player.append(tone(300.0, 0.3, STREAM_SAMPLE_RATE));

        // Every connection gets the same frames.
        let first: Vec<u64> = collect_span(&mut receivers[0], Duration::from_millis(300))
            .await
            .iter()
            .map(|packet| packet.timestamp)
            .collect();
        let last = *first.last().unwrap();
        for receiver in &mut receivers[1..] {
            let mut timestamps = Vec::new();
            while timestamps.last() < Some(&last) {
                let packet = tokio::time::timeout(WAIT, receiver.recv())
                    .await
                    .unwrap()
                    .unwrap();
                timestamps.push(packet.timestamp);
            }
            assert_eq!(timestamps, first);
        }

        // Encoded once: no more frames than 20 ms steps of real time have
        // passed, where one encoding per connection would be three times that.
        let encoded = streams.encoded_frames(1);
        let elapsed = started.elapsed().as_millis() as u64 / 20 + 2;
        assert!(
            encoded <= elapsed,
            "{encoded} frames encoded in {elapsed} steps"
        );
    }

    #[tokio::test]
    async fn a_page_that_needs_a_tap_or_paused_is_not_listening() {
        let streams = DeviceStreams::default();
        let _connection = streams.subscribe(8).unwrap();
        assert!(streams.is_listening(8));
        for state in [PageState::NeedsTap, PageState::Paused] {
            streams.set_page_report(
                8,
                PageReport {
                    state,
                    output: None,
                },
            );
            assert!(!streams.is_listening(8), "{state:?}");
            assert!(streams.is_connected(8));
        }
        // A reconnecting page starts fresh.
        let _again = streams.subscribe(8).unwrap();
        assert!(streams.is_listening(8));
    }

    #[tokio::test]
    async fn an_idle_stream_sends_nothing_and_encodes_nothing_unheard() {
        let streams = DeviceStreams::default();
        // Nobody listening: the stream runs, but nothing is encoded.
        let _ = streams.mixer(3).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(streams.encoded_frames(3), 0);
        assert!(!streams.is_listening(3));

        // Listening with nothing playing: not even DTX comfort-noise
        // updates go out, so the browser has nothing to acknowledge.
        let mut receiver = streams.subscribe(3).unwrap();
        let packets = collect(&mut receiver, Duration::from_millis(1_500)).await;
        assert!(packets.is_empty(), "{} packets while idle", packets.len());

        drop(receiver);
        assert!(!streams.is_listening(3));
        streams.remove(3);
        assert_eq!(streams.encoded_frames(3), 0, "gone after removal");
    }
}
