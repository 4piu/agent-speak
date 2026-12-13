use std::{
    collections::{BTreeMap, HashSet},
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, RecvTimeoutError};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value, json};
use thiserror::Error;

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
    },
    core::{Owned, PCWSTR},
};

use crate::config::TtsConfig;

use super::{MAX_AUDIO_BYTES, MAX_CONTROL_BYTES, MAX_STDERR_BYTES, SHUTDOWN_GRACE_MS};

/// The hello exchange is UTP1 in every major; Agent Speak speaks only
/// major 2 (UtterPipe SPEC-V2), so every later frame is UTP2.
const HELLO_MAGIC: &[u8; 4] = b"UTP1";
const MAGIC: &[u8; 4] = b"UTP2";
const CONTROL: u8 = 0x01;
const DATA: u8 = 0x02;
pub(crate) const END: u8 = 0b01;
pub(crate) const ABORT: u8 = 0b10;
/// The largest UTP2 data frame payload (SPEC-V2 §4.2).
pub(crate) const MAX_DATA_FRAME_BYTES: usize = 1024 * 1024;
/// Each audio stream's starting credit. About 43 s of 24 kHz mono PCM, so a
/// provider rarely waits on playback; credit returns as audio is consumed.
pub(crate) const INITIAL_STREAM_WINDOW_BYTES: u64 = 2 * 1024 * 1024;
/// The most syntheses Agent Speak runs at once on one provider.
pub(crate) const MAX_SYNTHESIS_SLOTS: u64 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionKind {
    Inspect,
    Runtime,
    Management,
}

impl SessionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Runtime => "runtime",
            Self::Management => "management",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryMode {
    Complete,
    Incremental,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AudioDelivery {
    pub mode: DeliveryMode,
    pub format: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProviderIdentity {
    pub slug: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
}

#[derive(Clone, Debug)]
pub struct Capabilities {
    pub synthesis: bool,
    pub cancellation: bool,
    pub catalog: bool,
    pub prepare: bool,
    pub remove: bool,
    pub asset_import: bool,
}

impl Capabilities {
    fn from_names(names: &[String]) -> Self {
        let has = |name: &str| names.iter().any(|item| item == name);
        Self {
            synthesis: has("synthesis"),
            cancellation: has("synthesis.cancel"),
            catalog: has("catalog"),
            prepare: has("prepare"),
            remove: has("remove"),
            asset_import: has("asset.import"),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub item_kind: String,
    pub patchable_provider_options: Vec<String>,
    pub patchable_utterance_options: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportKindDescriptor {
    pub id: String,
    pub name: String,
    pub media_types: Vec<String>,
    pub max_source_bytes: u64,
    pub patchable_provider_options: Vec<String>,
    pub patchable_utterance_options: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ProviderInfo {
    pub executable: PathBuf,
    pub protocol_version: u64,
    /// The most synthesis slots the provider grants (hello `max_slots`).
    pub max_synthesis_slots: u64,
    pub provider: ProviderIdentity,
    pub capabilities: Capabilities,
    pub audio_deliveries: Vec<AudioDelivery>,
    pub provider_options_schema: Value,
    pub catalogs: Vec<CatalogDescriptor>,
    pub import_kinds: Vec<ImportKindDescriptor>,
}

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("{0}")]
    Discovery(String),
    #[error("provider process failed: {0}")]
    Process(String),
    /// Playing the provider's audio failed (for example, the output
    /// couldn't be opened). Only that speech fails; the provider is fine.
    #[error("{0}")]
    Output(String),
    #[error("provider protocol error: {0}")]
    Protocol(String),
    #[error("provider request failed ({code}): {message}")]
    Remote { code: String, message: String },
    #[error("provider operation timed out")]
    Timeout,
    /// The host stopped waiting, on request (a download's Stop).
    #[error("stopped")]
    Stopped,
    #[error("provider configuration is invalid: {0}")]
    Configuration(String),
}

impl From<io::Error> for ProviderError {
    fn from(value: io::Error) -> Self {
        Self::Process(value.to_string())
    }
}

#[derive(Debug)]
pub(crate) enum Frame {
    Control(Value),
    /// A provider stream's data frame; `flags` holds `END` or `ABORT`.
    Data {
        stream: u32,
        flags: u8,
        bytes: Vec<u8>,
    },
}

#[derive(Deserialize)]
struct HelloResult {
    protocol: String,
    version: u64,
    framing: String,
    provider: ProviderIdentity,
    capabilities: Vec<String>,
    audio_deliveries: Vec<Value>,
    utterance_schema_profile: String,
    provider_options_schema: Value,
    management_options_schema: Value,
    catalogs: Vec<CatalogDescriptor>,
    import_kinds: Vec<ImportKindDescriptor>,
    #[serde(default)]
    extensions: Vec<Value>,
    #[serde(default)]
    required_extensions: Vec<Value>,
    #[serde(default)]
    max_slots: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RuntimeInitialization {
    pub audio_deliveries: Vec<AudioDelivery>,
    /// Syntheses the provider runs at once in this session.
    pub synthesis_slots: usize,
    pub utterance_options_schema: Value,
    pub utterance_options_schema_digest: String,
    pub configured_utterance_options: Map<String, Value>,
}

pub(crate) struct Client {
    pub info: ProviderInfo,
    pub session: SessionKind,
    writer: Option<Arc<Mutex<ChildStdin>>>,
    pub frames: Receiver<Result<Frame, ProviderError>>,
    pub runtime_initialization: Option<RuntimeInitialization>,
    child: Child,
    #[cfg(windows)]
    job: WindowsJobObject,
    next_id: u64,
    _stderr: Arc<Mutex<Vec<u8>>>,
}

impl Client {
    pub fn spawn(
        executable: &Path,
        slug: &str,
        session: SessionKind,
        provider_environment: &[String],
    ) -> Result<Self, ProviderError> {
        Self::spawn_with(executable, slug, session, provider_environment, &[])
    }

    /// As [`Client::spawn`], also setting `values`: secrets the web UI
    /// keeps for an engine (a Hugging Face token), never from the browser.
    pub fn spawn_with(
        executable: &Path,
        slug: &str,
        session: SessionKind,
        provider_environment: &[String],
        values: &[(&str, &str)],
    ) -> Result<Self, ProviderError> {
        let mut command = Command::new(executable);
        command
            .args(["protocol", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // A dedicated process group lets cancellation clean up provider-created
            // descendants without involving a shell.
            command.process_group(0);
        }
        for (key, value) in baseline_environment(provider_environment)? {
            command.env(key, value);
        }
        for (key, value) in values {
            command.env(key, value);
        }
        #[cfg(windows)]
        let job = WindowsJobObject::new().map_err(|error| {
            ProviderError::Process(format!(
                "provider kill-on-close Windows Job Object could not be created; refusing to spawn without descendant cleanup: {error}"
            ))
        })?;
        let child = spawn_when_not_busy(&mut command).map_err(|source| {
            ProviderError::Process(format!(
                "could not start '{}': {source}",
                executable.display()
            ))
        })?;
        #[cfg(windows)]
        let mut child = child;
        #[cfg(windows)]
        job.assign(&mut child).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            ProviderError::Process(format!(
                "provider process could not be assigned to a kill-on-close Windows Job Object; refusing to start without descendant cleanup: {error}"
            ))
        })?;
        #[cfg(windows)]
        let mut guard = SpawnGuard::new(child, job);
        #[cfg(not(windows))]
        let mut guard = SpawnGuard::new(child);

        let stdin = guard
            .child_mut()
            .stdin
            .take()
            .ok_or_else(|| ProviderError::Process("provider stdin was not piped".into()))?;
        let mut stdout = guard
            .child_mut()
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Process("provider stdout was not piped".into()))?;
        let mut child_stderr = guard
            .child_mut()
            .stderr
            .take()
            .ok_or_else(|| ProviderError::Process("provider stderr was not piped".into()))?;

        let (frame_tx, frame_rx) = crossbeam_channel::bounded(8);
        thread::Builder::new()
            .name(format!("utterpipe-{slug}-stdout"))
            .spawn(move || {
                // The hello response is the provider's first frame and is
                // UTP1; everything after it is UTP2.
                let mut utp2 = false;
                loop {
                    let frame = if utp2 {
                        read_frame(&mut stdout)
                    } else {
                        read_hello_frame(&mut stdout)
                    };
                    utp2 = true;
                    match frame {
                        Ok(Some(frame)) => {
                            if frame_tx.send(Ok(frame)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {
                            let _ = frame_tx
                                .send(Err(ProviderError::Process("provider closed stdout".into())));
                            break;
                        }
                        Err(error) => {
                            let _ = frame_tx.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| ProviderError::Process(error.to_string()))?;

        let stderr = Arc::new(Mutex::new(Vec::new()));
        let retained = stderr.clone();
        thread::Builder::new()
            .name(format!("utterpipe-{slug}-stderr"))
            .spawn(move || {
                let mut buffer = [0_u8; 8192];
                while let Ok(read) = child_stderr.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    let mut output = retained
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let available = MAX_STDERR_BYTES.saturating_sub(output.len());
                    output.extend_from_slice(&buffer[..read.min(available)]);
                }
            })
            .map_err(|error| ProviderError::Process(error.to_string()))?;

        let writer = Arc::new(Mutex::new(stdin));
        let hello_id = "hello";
        write_hello(
            &writer,
            hello_id,
            json!({
                "protocol": "utterpipe.tts",
                "versions": [2],
                "extensions": [],
                "expected_provider": slug,
                "session": session.as_str(),
                "utterance_schema_profiles": ["utterpipe.utterance-options/1"],
                "host": {"name": "agent-speak", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        let result = wait_response(&frame_rx, hello_id, Duration::from_secs(5), None)?.0;
        let hello: HelloResult = serde_json::from_value(result)
            .map_err(|error| ProviderError::Protocol(format!("invalid hello result: {error}")))?;
        let (audio_deliveries, max_synthesis_slots) = validate_hello(&hello, slug, session)?;
        let info = ProviderInfo {
            executable: executable.to_owned(),
            protocol_version: hello.version,
            max_synthesis_slots,
            provider: hello.provider,
            capabilities: Capabilities::from_names(&hello.capabilities),
            audio_deliveries,
            provider_options_schema: hello.provider_options_schema,
            catalogs: hello.catalogs,
            import_kinds: hello.import_kinds,
        };
        let spawned = guard.disarm();
        Ok(Self {
            info,
            session,
            writer: Some(writer),
            frames: frame_rx,
            runtime_initialization: None,
            child: spawned.child,
            #[cfg(windows)]
            job: spawned.job,
            next_id: 1,
            _stderr: stderr,
        })
    }

    pub fn initialize(
        &mut self,
        tts: &TtsConfig,
        data: &Path,
        cache: &Path,
    ) -> Result<Option<RuntimeInitialization>, ProviderError> {
        let provider = tts.utterpipe().ok_or_else(|| {
            ProviderError::Configuration(
                "UtterPipe initialization requires an external provider".into(),
            )
        })?;
        let provider_options = toml_table_to_json(&provider.provider_options)?;
        let id = self.next_request_id();
        let mut params = json!({
            "data_dir": unicode_path(data, "provider data directory")?,
            "cache_dir": unicode_path(cache, "provider cache directory")?,
            "provider_options": provider_options,
        });
        let preferred = if provider.audio_deliveries.is_empty() {
            host_audio_deliveries()
        } else {
            provider
                .audio_deliveries
                .iter()
                .map(|delivery| AudioDelivery {
                    mode: match delivery.mode.as_str() {
                        "complete" => DeliveryMode::Complete,
                        "incremental" => DeliveryMode::Incremental,
                        _ => unreachable!("configuration was validated"),
                    },
                    format: delivery.format.clone(),
                })
                .collect()
        };
        let offered: Vec<_> = preferred
            .into_iter()
            .filter(|delivery| self.info.audio_deliveries.contains(delivery))
            .collect();
        if self.session == SessionKind::Runtime {
            if offered.is_empty() {
                return Err(ProviderError::Configuration(
                    "provider and Agent Speak have no compatible audio delivery".into(),
                ));
            }
            params["limits"] = json!({
                "max_text_code_points": tts.maximum_characters,
                "max_audio_bytes": MAX_AUDIO_BYTES,
                "synthesis_timeout_ms": super::SYNTHESIS_TIMEOUT_MS,
            });
            params["accepted_audio_deliveries"] = json!(offered);
            params["slots"] =
                json!({"synthesis": self.info.max_synthesis_slots.min(MAX_SYNTHESIS_SLOTS)});
            params["initial_stream_window_bytes"] = json!(INITIAL_STREAM_WINDOW_BYTES);
        }
        let result =
            self.call_with_id(&id, "session.initialize", params, Duration::from_secs(120))?;
        if result.get("ready").and_then(Value::as_bool) != Some(true) {
            return Err(ProviderError::Protocol(
                "initialize did not return ready=true".into(),
            ));
        }
        if self.session == SessionKind::Management {
            return Ok(None);
        }
        let requested = self.info.max_synthesis_slots.min(MAX_SYNTHESIS_SLOTS);
        let synthesis_slots = result
            .get("slots")
            .and_then(Value::as_object)
            .filter(|slots| slots.len() == 1)
            .and_then(|slots| slots.get("synthesis"))
            .and_then(Value::as_u64)
            .filter(|granted| (1..=requested).contains(granted))
            .ok_or_else(|| {
                ProviderError::Protocol(
                    "initialize must grant 1 up to the requested synthesis slots".into(),
                )
            })?;
        let audio_deliveries: Vec<AudioDelivery> =
            serde_json::from_value(result.get("audio_deliveries").cloned().ok_or_else(|| {
                ProviderError::Protocol("initialize omitted audio_deliveries".into())
            })?)
            .map_err(|_| {
                ProviderError::Protocol("initialize returned invalid audio_deliveries".into())
            })?;
        if audio_deliveries.is_empty()
            || audio_deliveries.len() > offered.len()
            || has_duplicates(&audio_deliveries)
            || !order_preserving_subset(&audio_deliveries, &offered)
        {
            return Err(ProviderError::Protocol(
                "initialize returned an invalid or reordered audio delivery set".into(),
            ));
        }
        let schema = result
            .get("utterance_options_schema")
            .cloned()
            .ok_or_else(|| {
                ProviderError::Protocol("initialize omitted utterance_options_schema".into())
            })?;
        let digest = result
            .get("utterance_options_schema_digest")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProviderError::Protocol("initialize omitted utterance_options_schema_digest".into())
            })?
            .to_owned();
        super::schema::validate_schema_and_digest(&schema, &digest)
            .map_err(ProviderError::Protocol)?;
        let provider_properties = self.info.provider_options_schema["properties"]
            .as_object()
            .expect("provider schema was validated");
        let utterance_properties = schema["properties"]
            .as_object()
            .expect("utterance schema was validated");
        if utterance_properties
            .keys()
            .any(|name| provider_properties.contains_key(name))
        {
            return Err(ProviderError::Protocol(
                "provider and utterance option schemas contain overlapping top-level names".into(),
            ));
        }
        let configured_utterance_options = toml_table_to_json(&provider.utterance_options)?
            .as_object()
            .cloned()
            .expect("a TOML table converts to a JSON object");
        super::schema::validate_request(&configured_utterance_options, Some(&schema))
            .map_err(ProviderError::Configuration)?;
        super::schema::project_allowed_properties(&schema, &provider.agent_utterance_options)
            .map_err(ProviderError::Configuration)?;

        let initialized = RuntimeInitialization {
            audio_deliveries,
            synthesis_slots: usize::try_from(synthesis_slots).unwrap_or(1),
            utterance_options_schema: schema,
            utterance_options_schema_digest: digest,
            configured_utterance_options,
        };
        self.runtime_initialization = Some(initialized.clone());
        Ok(Some(initialized))
    }

    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        let id = self.next_request_id();
        self.call_with_id(&id, method, params, timeout)
    }

    pub fn call_with_id(
        &mut self,
        id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        write_request(self.writer()?, id, method, params)?;
        wait_response(&self.frames, id, timeout, None).map(|result| result.0)
    }

    pub(crate) fn writer(&self) -> Result<&Arc<Mutex<ChildStdin>>, ProviderError> {
        self.writer
            .as_ref()
            .ok_or_else(|| ProviderError::Process("provider stdin is already closed".into()))
    }

    pub fn call_with_events(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        let id = self.next_request_id();
        self.call_with_events_until(&id, method, params, timeout, None)
    }

    /// As [`Self::call_with_events`] under request `id`, giving up with
    /// [`ProviderError::Stopped`] once `stop` is set. The request is still
    /// running then: end the session with [`Self::shutdown_with_active`].
    pub fn call_with_events_until(
        &mut self,
        id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
        stop: Option<&AtomicBool>,
    ) -> Result<Value, ProviderError> {
        let operation_id = params
            .get("operation_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProviderError::Configuration(
                    "event-producing provider call requires operation_id".into(),
                )
            })?
            .to_owned();
        write_request(self.writer()?, id, method, params)?;
        wait_response_until(&self.frames, id, timeout, Some(&operation_id), stop)
            .map(|result| result.0)
    }

    pub fn next_request_id(&mut self) -> String {
        let id = format!("req-{}", self.next_id);
        self.next_id += 1;
        id
    }

    pub fn shutdown(mut self) -> Result<(), ProviderError> {
        let result = self
            .call(
                "session.shutdown",
                json!({}),
                Duration::from_millis(SHUTDOWN_GRACE_MS),
            )
            .and_then(validate_shutdown_result);
        self.await_exit(result)
    }

    /// Shutdown with syntheses still active: the provider ends each of them
    /// (`ABORT`, then `cancelled`) before answering (SPEC-V2 §12). Those
    /// frames are expected here and dropped; `active` names the requests.
    pub fn shutdown_with_active(mut self, active: &HashSet<String>) -> Result<(), ProviderError> {
        let id = self.next_request_id();
        let result = write_request(self.writer()?, &id, "session.shutdown", json!({}))
            .and_then(|()| {
                let deadline = Instant::now() + Duration::from_millis(SHUTDOWN_GRACE_MS);
                loop {
                    let frame = self
                        .frames
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .map_err(|_| ProviderError::Timeout)??;
                    let Frame::Control(value) = frame else {
                        continue;
                    };
                    let response_id = value.get("id").and_then(Value::as_str);
                    if response_id == Some(id.as_str()) {
                        break response_result_object(&value);
                    }
                    if value.get("kind").and_then(Value::as_str) == Some("response")
                        && !response_id.is_some_and(|other| active.contains(other))
                    {
                        break Err(ProviderError::Protocol(
                            "unexpected response during shutdown".into(),
                        ));
                    }
                }
            })
            .and_then(validate_shutdown_result);
        self.await_exit(result)
    }

    fn await_exit(mut self, result: Result<(), ProviderError>) -> Result<(), ProviderError> {
        // The provider may use an uncancellable blocking stdin reader. Closing the
        // host's last pipe handle after the shutdown response lets that reader see
        // EOF so the provider runtime can exit cleanly.
        self.writer.take();
        let deadline = Instant::now() + Duration::from_millis(SHUTDOWN_GRACE_MS);
        loop {
            match self.child.try_wait()? {
                Some(status) if status.success() => break,
                Some(status) => {
                    return Err(ProviderError::Process(format!(
                        "provider exited unsuccessfully after shutdown: {status}"
                    )));
                }
                None if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                None => {
                    self.terminate_process_tree();
                    let _ = self.child.wait();
                    return Err(ProviderError::Process(
                        "provider did not exit after shutdown".into(),
                    ));
                }
            }
        }
        result
    }

    pub fn terminate(&mut self) {
        self.terminate_process_tree();
        let _ = self.child.wait();
    }

    fn terminate_process_tree(&mut self) {
        #[cfg(windows)]
        self.job.terminate();
        terminate_process_tree(&mut self.child);
    }
}

struct SpawnGuard {
    child: Option<Child>,
    #[cfg(windows)]
    job: Option<WindowsJobObject>,
}

struct SpawnedProvider {
    child: Child,
    #[cfg(windows)]
    job: WindowsJobObject,
}

impl SpawnGuard {
    #[cfg(not(windows))]
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    #[cfg(windows)]
    fn new(child: Child, job: WindowsJobObject) -> Self {
        Self {
            child: Some(child),
            job: Some(job),
        }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child
            .as_mut()
            .expect("spawn guard always owns the provider child while armed")
    }

    fn disarm(mut self) -> SpawnedProvider {
        SpawnedProvider {
            child: self
                .child
                .take()
                .expect("spawn guard always owns the provider child while armed"),
            #[cfg(windows)]
            job: self
                .job
                .take()
                .expect("spawn guard always owns the provider job while armed"),
        }
    }
}

impl Drop for SpawnGuard {
    fn drop(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        terminate_process_tree(child);
        let _ = child.wait();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.terminate_process_tree();
            let _ = self.child.wait();
        }
    }
}

fn terminate_process_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        let process_group = -(child.id() as i32);
        // SAFETY: The provider is spawned as leader of this dedicated process group.
        // A negative PID targets exactly that group; failure is handled by the direct
        // child kill fallback below.
        unsafe {
            libc::kill(process_group, libc::SIGKILL);
        }
    }
    // This is a final fallback for the direct child. On Windows the retained Job
    // Object is terminated before this call; on Unix the process group is killed.
    let _ = child.kill();
}

#[cfg(windows)]
struct WindowsJobObject {
    handle: Owned<HANDLE>,
}

#[cfg(windows)]
impl WindowsJobObject {
    fn assign(&self, child: &mut Child) -> windows::core::Result<()> {
        let process = HANDLE(child.as_raw_handle());
        // SAFETY: `process` is the live provider process handle owned by `child`,
        // and `self.handle` remains owned by Client for at least as long as child.
        unsafe {
            AssignProcessToJobObject(*self.handle, process)?;
        }
        Ok(())
    }

    fn new() -> windows::core::Result<Self> {
        // SAFETY: Null security attributes and name request a private job with
        // default security. Owned takes responsibility for the returned handle.
        let handle = unsafe { Owned::new(CreateJobObjectW(None, PCWSTR::null())?) };
        let limits = kill_on_close_job_limits();
        // SAFETY: The pointer and size describe `limits` exactly for the requested
        // JobObjectExtendedLimitInformation information class.
        unsafe {
            SetInformationJobObject(
                *handle,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
        }
        Ok(Self { handle })
    }

    fn terminate(&self) {
        // SAFETY: The handle is a live Job Object owned by this value. Failure is
        // followed by the direct-child fallback and wait in the caller.
        let _ = unsafe { TerminateJobObject(*self.handle, 1) };
    }
}

#[cfg(windows)]
fn kill_on_close_job_limits() -> JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    limits
}

/// The hello result's audio deliveries and synthesis slot maximum.
fn validate_hello(
    hello: &HelloResult,
    slug: &str,
    session: SessionKind,
) -> Result<(Vec<AudioDelivery>, u64), ProviderError> {
    if hello.protocol != "utterpipe.tts"
        || hello.version != 2
        || hello.framing != "UTP2"
        || hello.provider.slug != slug
        || hello.utterance_schema_profile != "utterpipe.utterance-options/1"
    {
        return Err(ProviderError::Protocol(
            "provider identity or protocol version does not match configuration".into(),
        ));
    }
    if hello.capabilities.len() > 64
        || !hello.capabilities.iter().any(|name| name == "synthesis")
        || has_duplicates(&hello.capabilities)
        || hello
            .capabilities
            .iter()
            .any(|name| !valid_capability_name(name))
    {
        return Err(ProviderError::Protocol(
            "provider advertised invalid capabilities".into(),
        ));
    }
    let audio_deliveries = known_audio_deliveries(&hello.audio_deliveries)?;
    if !audio_deliveries
        .iter()
        .any(|delivery| delivery.mode == DeliveryMode::Complete)
    {
        return Err(ProviderError::Protocol(
            "provider did not advertise a registered complete audio delivery".into(),
        ));
    }
    if [&hello.provider.name, &hello.provider.vendor]
        .into_iter()
        .any(|value| {
            value.is_empty() || value.chars().count() > 256 || value.chars().any(char::is_control)
        })
        || !valid_semver(&hello.provider.version)
    {
        return Err(ProviderError::Protocol(
            "provider identity contains an invalid name, vendor, or SemVer product version".into(),
        ));
    }
    // Agent Speak offers no extensions, so none may be accepted or required.
    if !hello.extensions.is_empty() || !hello.required_extensions.is_empty() {
        return Err(ProviderError::Protocol(
            "provider accepted or required an extension Agent Speak did not offer".into(),
        ));
    }
    let slot_maximum = |class: &str| {
        hello
            .max_slots
            .get(class)
            .and_then(Value::as_u64)
            .filter(|maximum| *maximum >= 1)
    };
    let max_synthesis_slots = slot_maximum("synthesis");
    if hello.max_slots.keys().any(|class| {
        !matches!(class.as_str(), "synthesis" | "management") || slot_maximum(class).is_none()
    }) || session == SessionKind::Runtime && max_synthesis_slots.is_none()
    {
        return Err(ProviderError::Protocol(
            "provider advertised invalid slot maximums".into(),
        ));
    }
    validate_fixed_options_schema(&hello.provider_options_schema, false)?;
    validate_fixed_options_schema(&hello.management_options_schema, true)?;
    let has_catalog = hello.capabilities.iter().any(|name| name == "catalog");
    let has_import = hello.capabilities.iter().any(|name| name == "asset.import");
    let provider_properties = hello.provider_options_schema["properties"]
        .as_object()
        .expect("fixed options schema was validated");
    if hello.catalogs.len() > 32
        || hello.import_kinds.len() > 16
        || has_catalog == hello.catalogs.is_empty()
        || has_import == hello.import_kinds.is_empty()
        || has_duplicates_by(&hello.catalogs, |catalog| &catalog.id)
        || has_duplicates_by(&hello.import_kinds, |kind| &kind.id)
        || hello.catalogs.iter().any(|catalog| {
            !valid_descriptor_id(&catalog.id)
                || !valid_descriptor_id(&catalog.item_kind)
                || !valid_display_text(&catalog.name, 80)
                || !valid_display_text(&catalog.description, 512)
                || !valid_patchable_options(
                    &catalog.patchable_provider_options,
                    provider_properties,
                )
                || !valid_patchable_option_names(&catalog.patchable_utterance_options)
        })
        || hello.import_kinds.iter().any(|kind| {
            !valid_descriptor_id(&kind.id)
                || !valid_display_text(&kind.name, 80)
                || kind.media_types.is_empty()
                || kind.max_source_bytes == 0
                || has_duplicates(&kind.media_types)
                || kind.media_types.iter().any(|media_type| {
                    media_type.len() > 128
                        || !media_type.contains('/')
                        || media_type.chars().any(char::is_control)
                })
                || !valid_patchable_options(&kind.patchable_provider_options, provider_properties)
                || !valid_patchable_option_names(&kind.patchable_utterance_options)
        })
    {
        return Err(ProviderError::Protocol(
            "provider advertised invalid catalog or import descriptors".into(),
        ));
    }
    Ok((audio_deliveries, max_synthesis_slots.unwrap_or(1)))
}

fn known_audio_deliveries(values: &[Value]) -> Result<Vec<AudioDelivery>, ProviderError> {
    if values.is_empty() || values.len() > 32 {
        return Err(ProviderError::Protocol(
            "provider advertised an invalid number of audio deliveries".into(),
        ));
    }
    let mut seen = HashSet::new();
    let mut known = Vec::new();
    for value in values {
        let object = value.as_object().ok_or_else(|| {
            ProviderError::Protocol("audio delivery descriptor is not an object".into())
        })?;
        let mode = object
            .get("mode")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::Protocol("audio delivery mode is not a string".into()))?;
        let format = object
            .get("format")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProviderError::Protocol("audio delivery format is not a string".into())
            })?;
        if mode.is_empty()
            || mode.len() > 32
            || mode.chars().any(char::is_control)
            || format.is_empty()
            || format.len() > 256
            || format.chars().any(char::is_control)
            || !seen.insert((mode.to_owned(), format.to_owned()))
        {
            return Err(ProviderError::Protocol(
                "provider advertised a malformed or duplicate audio delivery".into(),
            ));
        }
        let mode = match mode {
            "complete" => DeliveryMode::Complete,
            "incremental" => DeliveryMode::Incremental,
            _ => continue,
        };
        let delivery = AudioDelivery {
            mode,
            format: format.to_owned(),
        };
        if registered_audio_delivery(&delivery) {
            known.push(delivery);
        }
    }
    Ok(known)
}

fn host_audio_deliveries() -> Vec<AudioDelivery> {
    [
        (DeliveryMode::Incremental, "audio/ogg;codecs=opus"),
        (DeliveryMode::Incremental, "audio/mpeg"),
        (DeliveryMode::Incremental, "audio/pcm;codec=pcm_s16le"),
        (DeliveryMode::Complete, "audio/ogg;codecs=opus"),
        (DeliveryMode::Complete, "audio/mpeg"),
        (DeliveryMode::Complete, "audio/wav;codec=pcm_s16le"),
    ]
    .into_iter()
    .map(|(mode, format)| AudioDelivery {
        mode,
        format: format.into(),
    })
    .collect()
}

fn registered_audio_delivery(delivery: &AudioDelivery) -> bool {
    matches!(
        (delivery.mode, delivery.format.as_str()),
        (DeliveryMode::Complete, "audio/wav;codec=pcm_s16le")
            | (DeliveryMode::Incremental, "audio/pcm;codec=pcm_s16le")
            | (
                DeliveryMode::Complete | DeliveryMode::Incremental,
                "audio/mpeg" | "audio/ogg;codecs=opus" | "audio/aac" | "audio/flac",
            )
    )
}

fn validate_fixed_options_schema(schema: &Value, management: bool) -> Result<(), ProviderError> {
    if serde_json::to_vec(schema).map_or(true, |encoded| encoded.len() > 262_144) {
        return Err(ProviderError::Protocol(
            "provider options schema exceeds its byte limit".into(),
        ));
    }
    let root = schema.as_object().ok_or_else(|| {
        ProviderError::Protocol("provider options schema root is not an object".into())
    })?;
    if root.get("$schema").and_then(Value::as_str)
        != Some("https://json-schema.org/draft/2020-12/schema")
        || root.get("type").and_then(Value::as_str) != Some("object")
        || root.get("additionalProperties").and_then(Value::as_bool) != Some(false)
        || !root.get("properties").is_some_and(Value::is_object)
        || management
            && (root
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|required| !required.is_empty())
                || root
                    .get("minProperties")
                    .and_then(Value::as_u64)
                    .is_some_and(|minimum| minimum > 0))
    {
        return Err(ProviderError::Protocol(
            "provider options schema does not have a valid closed object root".into(),
        ));
    }
    validate_schema_references(schema, 0)
}

fn validate_schema_references(value: &Value, depth: usize) -> Result<(), ProviderError> {
    if depth > 16 {
        return Err(ProviderError::Protocol(
            "provider options schema nesting exceeds sixteen".into(),
        ));
    }
    match value {
        Value::Object(object) => {
            if object
                .get("$ref")
                .and_then(Value::as_str)
                .is_some_and(|reference| !reference.starts_with('#'))
            {
                return Err(ProviderError::Protocol(
                    "provider options schema contains a remote reference".into(),
                ));
            }
            for member in object.values() {
                validate_schema_references(member, depth + 1)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                validate_schema_references(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn valid_descriptor_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && value.len() <= 64
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn valid_capability_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && value.len() <= 64
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn valid_patchable_options(names: &[String], properties: &serde_json::Map<String, Value>) -> bool {
    names.len() <= 64
        && !has_duplicates(names)
        && names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= 256
                && !name.chars().any(char::is_control)
                && properties.get(name).is_some_and(|property| {
                    property.get("writeOnly").and_then(Value::as_bool) != Some(true)
                })
        })
}

fn valid_patchable_option_names(names: &[String]) -> bool {
    names.len() <= 64
        && !has_duplicates(names)
        && names.iter().all(|name| {
            let mut bytes = name.bytes();
            bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
                && name.len() <= 64
                && bytes
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
}

fn order_preserving_subset<T: PartialEq>(subset: &[T], values: &[T]) -> bool {
    let mut remaining = values;
    for item in subset {
        let Some(index) = remaining.iter().position(|candidate| candidate == item) else {
            return false;
        };
        remaining = &remaining[index + 1..];
    }
    true
}

fn valid_display_text(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.chars().count() <= maximum
        && !value
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\t' | '\n' | '\r'))
}

fn has_duplicates<T: PartialEq>(items: &[T]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items[..index].contains(item))
}

fn has_duplicates_by<T, K: PartialEq + ?Sized>(items: &[T], key: impl Fn(&T) -> &K) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items[..index].iter().any(|prior| key(prior) == key(item)))
}

/// A response's result object, or its error.
fn response_result_object(value: &Value) -> Result<Value, ProviderError> {
    match (value.get("result"), value.get("error")) {
        (Some(result), None) if result.is_object() => Ok(result.clone()),
        (None, Some(error)) => Err(remote_error(error)),
        _ => Err(ProviderError::Protocol(
            "response must contain exactly one result object or error".into(),
        )),
    }
}

fn validate_shutdown_result(result: Value) -> Result<(), ProviderError> {
    if result.get("accepted").and_then(Value::as_bool) != Some(true) {
        return Err(ProviderError::Protocol(
            "session.shutdown did not return accepted=true".into(),
        ));
    }
    Ok(())
}

fn valid_semver(value: &str) -> bool {
    let (version, build) = value
        .split_once('+')
        .map_or((value, None), |(left, right)| (left, Some(right)));
    if build.is_some_and(|build| !valid_semver_identifiers(build, false)) {
        return false;
    }
    let (core, prerelease) = version
        .split_once('-')
        .map_or((version, None), |(left, right)| (left, Some(right)));
    if prerelease.is_some_and(|prerelease| !valid_semver_identifiers(prerelease, true)) {
        return false;
    }
    let parts: Vec<_> = core.split('.').collect();
    parts.len() == 3
        && parts.into_iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'))
        })
}

fn valid_semver_identifiers(value: &str, reject_numeric_leading_zero: bool) -> bool {
    !value.is_empty()
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !(reject_numeric_leading_zero
                    && part.bytes().all(|byte| byte.is_ascii_digit())
                    && part.len() > 1
                    && part.starts_with('0'))
        })
}

pub(crate) fn write_request(
    writer: &Arc<Mutex<ChildStdin>>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<(), ProviderError> {
    let payload =
        serde_json::to_vec(&json!({"kind":"request", "id":id, "method":method, "params":params}))
            .map_err(|error| ProviderError::Protocol(error.to_string()))?;
    write_frame(
        &mut *writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        &payload,
    )
}

pub(crate) fn wait_response(
    frames: &Receiver<Result<Frame, ProviderError>>,
    id: &str,
    timeout: Duration,
    operation_id: Option<&str>,
) -> Result<(Value, Vec<Value>), ProviderError> {
    wait_response_until(frames, id, timeout, operation_id, None)
}

/// As [`wait_response`], giving up with [`ProviderError::Stopped`] soon
/// after `stop` is set.
pub(crate) fn wait_response_until(
    frames: &Receiver<Result<Frame, ProviderError>>,
    id: &str,
    timeout: Duration,
    operation_id: Option<&str>,
    stop: Option<&AtomicBool>,
) -> Result<(Value, Vec<Value>), ProviderError> {
    const STOP_CHECK: Duration = Duration::from_millis(100);
    let deadline = Instant::now() + timeout;
    let events = Vec::new();
    let mut progress_times = std::collections::VecDeque::new();
    loop {
        if stop.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            return Err(ProviderError::Stopped);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let slice = if stop.is_some() {
            remaining.min(STOP_CHECK)
        } else {
            remaining
        };
        let frame = match frames.recv_timeout(slice) {
            Ok(frame) => frame?,
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Err(RecvTimeoutError::Timeout) => return Err(ProviderError::Timeout),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ProviderError::Process(
                    "provider frame reader stopped".into(),
                ));
            }
        };
        match frame {
            Frame::Data { .. } => {
                return Err(ProviderError::Protocol("unexpected data frame".into()));
            }
            Frame::Control(value) => match value.get("kind").and_then(Value::as_str) {
                Some("event") => {
                    let name = validate_event_envelope(&value)?;
                    if name == "operation.progress" {
                        let expected = operation_id.ok_or_else(|| {
                            ProviderError::Protocol("unexpected operation.progress event".into())
                        })?;
                        validate_progress_event(&value["params"], expected)?;
                        let now = Instant::now();
                        while progress_times
                            .front()
                            .is_some_and(|time| now.duration_since(*time) >= Duration::from_secs(1))
                        {
                            progress_times.pop_front();
                        }
                        if progress_times.len() >= 10 {
                            return Err(ProviderError::Protocol(
                                "provider exceeded the progress event rate limit".into(),
                            ));
                        }
                        progress_times.push_back(now);
                    }
                    // Unknown advisory events and validated progress are intentionally not
                    // retained: volume and operation duration are provider-controlled.
                }
                Some("response") => {
                    if value.get("id").and_then(Value::as_str) != Some(id) {
                        return Err(ProviderError::Protocol(
                            "response request ID mismatch".into(),
                        ));
                    }
                    let result = value.get("result");
                    let error = value.get("error");
                    match (result, error) {
                        (Some(result), None) if result.is_object() => {
                            return Ok((result.clone(), events));
                        }
                        (Some(_), None) => {
                            return Err(ProviderError::Protocol(
                                "response result must be an object".into(),
                            ));
                        }
                        (None, Some(error)) => return Err(remote_error(error)),
                        _ => {
                            return Err(ProviderError::Protocol(
                                "response must contain exactly one of result or error".into(),
                            ));
                        }
                    }
                }
                _ => return Err(ProviderError::Protocol("invalid control envelope".into())),
            },
        }
    }
}

pub(crate) fn remote_error(value: &Value) -> ProviderError {
    let Some(code) = value.get("code").and_then(Value::as_str) else {
        return ProviderError::Protocol("provider error omitted a string code".into());
    };
    let Some(message) = value.get("message").and_then(Value::as_str) else {
        return ProviderError::Protocol("provider error omitted a string message".into());
    };
    if code.is_empty()
        || code.len() > 64
        || !code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        || message.is_empty()
        || message.chars().count() > 512
        || message.chars().any(char::is_control)
    {
        return ProviderError::Protocol("provider error code or message is malformed".into());
    }
    ProviderError::Remote {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

fn validate_event_envelope(value: &Value) -> Result<&str, ProviderError> {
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

fn validate_progress_event(params: &Value, operation_id: &str) -> Result<(), ProviderError> {
    let phase = params.get("phase").and_then(Value::as_str);
    let completed = params.get("completed").and_then(Value::as_u64);
    let total = params.get("total");
    let unit = params.get("unit").and_then(Value::as_str);
    let message = params.get("message");
    if params.get("operation_id").and_then(Value::as_str) != Some(operation_id)
        || phase.is_none_or(|phase| !valid_descriptor_id(phase))
        || completed.is_none()
        || total.is_some_and(|total| {
            total
                .as_u64()
                .is_none_or(|total| completed.is_none_or(|completed| total < completed))
        })
        || !matches!(unit, Some("bytes" | "items" | "unknown"))
        || message.is_some_and(|message| {
            message
                .as_str()
                .is_none_or(|message| !valid_display_text(message, 512))
        })
    {
        return Err(ProviderError::Protocol(
            "provider returned an invalid operation.progress event".into(),
        ));
    }
    Ok(())
}

/// The UTP1 hello response: a control frame (v1 §4).
fn read_hello_frame(reader: &mut impl Read) -> Result<Option<Frame>, ProviderError> {
    let mut header = [0_u8; 12];
    if !read_header(reader, &mut header)? {
        return Ok(None);
    }
    if &header[..4] != HELLO_MAGIC || header[4] != CONTROL || header[5..8] != [0, 0, 0] {
        return Err(ProviderError::Protocol("invalid hello frame header".into()));
    }
    let length = u32::from_be_bytes(header[8..12].try_into().unwrap()) as usize;
    read_control(reader, length).map(Some)
}

/// One UTP2 frame, checked before its payload is read (SPEC-V2 §4.2).
/// Provider streams are odd.
fn read_frame(reader: &mut impl Read) -> Result<Option<Frame>, ProviderError> {
    let mut header = [0_u8; 16];
    if !read_header(reader, &mut header)? {
        return Ok(None);
    }
    let kind = header[4];
    let flags = header[5];
    let stream = u32::from_be_bytes(header[8..12].try_into().unwrap());
    let length = u32::from_be_bytes(header[12..16].try_into().unwrap()) as usize;
    let valid = &header[..4] == MAGIC
        && header[6..8] == [0, 0]
        && match kind {
            CONTROL => stream == 0 && flags == 0,
            DATA => {
                stream % 2 == 1
                    && flags & !(END | ABORT) == 0
                    && flags != END | ABORT
                    && length <= MAX_DATA_FRAME_BYTES
                    && (flags != ABORT || length == 0)
                    && (length != 0 || flags != 0)
            }
            _ => false,
        };
    if !valid {
        return Err(ProviderError::Protocol("invalid frame header".into()));
    }
    if kind == CONTROL {
        return read_control(reader, length).map(Some);
    }
    let mut bytes = vec![0_u8; length];
    reader
        .read_exact(&mut bytes)
        .map_err(|error| ProviderError::Protocol(format!("truncated frame payload: {error}")))?;
    Ok(Some(Frame::Data {
        stream,
        flags,
        bytes,
    }))
}

/// Fills `header`; `false` at a clean end of stream before it.
fn read_header(reader: &mut impl Read, header: &mut [u8]) -> Result<bool, ProviderError> {
    let mut first = [0_u8; 1];
    match reader.read(&mut first) {
        Ok(0) => return Ok(false),
        Ok(1) => header[0] = first[0],
        Ok(_) => unreachable!(),
        Err(error) => return Err(error.into()),
    }
    reader
        .read_exact(&mut header[1..])
        .map_err(|error| ProviderError::Protocol(format!("truncated frame header: {error}")))?;
    Ok(true)
}

fn read_control(reader: &mut impl Read, length: usize) -> Result<Frame, ProviderError> {
    if !(2..=MAX_CONTROL_BYTES).contains(&length) {
        return Err(ProviderError::Protocol(
            "frame payload length is outside protocol bounds".into(),
        ));
    }
    let mut payload = vec![0_u8; length];
    reader
        .read_exact(&mut payload)
        .map_err(|error| ProviderError::Protocol(format!("truncated frame payload: {error}")))?;
    let value = strict_json(&payload)?;
    if !value.is_object() {
        return Err(ProviderError::Protocol(
            "control payload is not a JSON object".into(),
        ));
    }
    Ok(Frame::Control(value))
}

fn strict_json(payload: &[u8]) -> Result<Value, ProviderError> {
    struct StrictValue(Value);

    impl<'de> Deserialize<'de> for StrictValue {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct StrictVisitor;

            impl<'de> Visitor<'de> for StrictVisitor {
                type Value = StrictValue;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a JSON value without duplicate object keys")
                }

                fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                    Ok(StrictValue(Value::Bool(value)))
                }

                fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                    if value.unsigned_abs() > 9_007_199_254_740_991 {
                        return Err(E::custom("integer is outside the exact JSON range"));
                    }
                    Ok(StrictValue(Value::Number(value.into())))
                }

                fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                    if value > 9_007_199_254_740_991 {
                        return Err(E::custom("integer is outside the exact JSON range"));
                    }
                    Ok(StrictValue(Value::Number(value.into())))
                }

                fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                    serde_json::Number::from_f64(value)
                        .map(|number| StrictValue(Value::Number(number)))
                        .ok_or_else(|| E::custom("non-finite JSON number"))
                }

                fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                    Ok(StrictValue(Value::String(value.to_owned())))
                }

                fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                    Ok(StrictValue(Value::String(value)))
                }

                fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                    Ok(StrictValue(Value::Null))
                }

                fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                    Ok(StrictValue(Value::Null))
                }

                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut sequence: A,
                ) -> Result<Self::Value, A::Error> {
                    let mut values = Vec::new();
                    while let Some(StrictValue(value)) = sequence.next_element::<StrictValue>()? {
                        values.push(value);
                    }
                    Ok(StrictValue(Value::Array(values)))
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut values = serde_json::Map::new();
                    let mut keys = HashSet::new();
                    while let Some(key) = map.next_key::<String>()? {
                        if !keys.insert(key.clone()) {
                            return Err(de::Error::custom(format!("duplicate object key '{key}'")));
                        }
                        let StrictValue(value) = map.next_value::<StrictValue>()?;
                        values.insert(key, value);
                    }
                    Ok(StrictValue(Value::Object(values)))
                }
            }

            deserializer.deserialize_any(StrictVisitor)
        }
    }

    let mut deserializer = serde_json::Deserializer::from_slice(payload);
    let StrictValue(value) = StrictValue::deserialize(&mut deserializer)
        .map_err(|error| ProviderError::Protocol(format!("invalid control JSON: {error}")))?;
    deserializer.end().map_err(|error| {
        ProviderError::Protocol(format!("invalid trailing control JSON: {error}"))
    })?;
    Ok(value)
}

/// A UTP2 control frame; the host opens no streams of its own.
fn write_frame(writer: &mut impl Write, payload: &[u8]) -> Result<(), ProviderError> {
    if payload.len() < 2 || payload.len() > MAX_CONTROL_BYTES {
        return Err(ProviderError::Protocol(
            "outbound frame length is invalid".into(),
        ));
    }
    let mut header = [0_u8; 16];
    header[..4].copy_from_slice(MAGIC);
    header[4] = CONTROL;
    header[12..16].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

/// The UTP1 hello request (v1 §4).
fn write_hello(
    writer: &Arc<Mutex<ChildStdin>>,
    id: &str,
    params: Value,
) -> Result<(), ProviderError> {
    let payload = serde_json::to_vec(
        &json!({"kind":"request", "id":id, "method":"protocol.hello", "params":params}),
    )
    .map_err(|error| ProviderError::Protocol(error.to_string()))?;
    let mut header = [0_u8; 12];
    header[..4].copy_from_slice(HELLO_MAGIC);
    header[4] = CONTROL;
    header[8..12].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    let mut writer = writer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    writer.write_all(&header)?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

/// Returns `bytes` of credit on one of the provider's streams (SPEC-V2 §6).
pub(crate) fn write_credit(
    writer: &Arc<Mutex<ChildStdin>>,
    stream: u32,
    bytes: u64,
) -> Result<(), ProviderError> {
    let payload = serde_json::to_vec(&json!({
        "kind":"event", "event":"stream.credit", "params":{"stream":stream, "bytes":bytes}
    }))
    .map_err(|error| ProviderError::Protocol(error.to_string()))?;
    write_frame(
        &mut *writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        &payload,
    )
}

/// Starts the engine, retrying briefly while its program is "busy". On Unix a
/// program that was just written (for example an engine installed a moment
/// ago) can't be run while another starting process still holds it open for
/// writing; that clears within milliseconds.
fn spawn_when_not_busy(command: &mut Command) -> std::io::Result<Child> {
    const BUSY: i32 = 26; // ETXTBSY on Linux and macOS
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(BUSY) && cfg!(unix) && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

fn baseline_environment(
    requested: &[String],
) -> Result<BTreeMap<OsString, OsString>, ProviderError> {
    let baseline = [
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "SYSTEMROOT",
        "WINDIR",
    ];
    let mut result = BTreeMap::new();
    for name in baseline {
        if let Some(value) = env::var_os(name) {
            result.insert(name.into(), value);
        }
    }
    for name in requested {
        let value = env::var_os(name).ok_or_else(|| {
            ProviderError::Configuration(format!(
                "required provider environment variable '{name}' is not set"
            ))
        })?;
        result.insert(name.into(), value);
    }
    Ok(result)
}

pub(crate) fn provider_directories(slug: &str) -> Result<(PathBuf, PathBuf), ProviderError> {
    #[cfg(windows)]
    {
        let base = env::var_os("LOCALAPPDATA")
            .ok_or_else(|| ProviderError::Configuration("LOCALAPPDATA is not set".into()))?;
        let root = PathBuf::from(base)
            .join("UtterPipe")
            .join("providers")
            .join(slug);
        Ok((root.join("data"), root.join("cache")))
    }
    #[cfg(target_os = "macos")]
    {
        let home = env::var_os("HOME")
            .ok_or_else(|| ProviderError::Configuration("HOME is not set".into()))?;
        let home = PathBuf::from(home);
        Ok((
            home.join("Library/Application Support/UtterPipe/providers")
                .join(slug)
                .join("data"),
            home.join("Library/Caches/UtterPipe/providers").join(slug),
        ))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = env::var_os("HOME")
            .ok_or_else(|| ProviderError::Configuration("HOME is not set".into()))?;
        let data = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&home).join(".local/share"));
        let cache = env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&home).join(".cache"));
        Ok((
            data.join("utterpipe/providers").join(slug),
            cache.join("utterpipe/providers").join(slug),
        ))
    }
}

pub(crate) fn ensure_provider_directories(data: &Path, cache: &Path) -> Result<(), ProviderError> {
    fs::create_dir_all(data)?;
    fs::create_dir_all(cache)?;
    #[cfg(unix)]
    for path in [data, cache] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let data = fs::canonicalize(data)?;
    let cache = fs::canonicalize(cache)?;
    if data == cache || data.starts_with(&cache) || cache.starts_with(&data) {
        return Err(ProviderError::Configuration(
            "provider data and cache directories must be distinct and non-nested".into(),
        ));
    }
    Ok(())
}

fn toml_table_to_json(table: &toml::Table) -> Result<Value, ProviderError> {
    serde_json::to_value(table).map_err(|error| {
        ProviderError::Configuration(format!("provider options could not be encoded: {error}"))
    })
}

pub(crate) fn unicode_path<'a>(
    path: &'a Path,
    description: &str,
) -> Result<&'a str, ProviderError> {
    path.to_str().ok_or_else(|| {
        ProviderError::Configuration(format!(
            "{description} is not valid Unicode and cannot be sent to an UtterPipe provider"
        ))
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    #[test]
    fn strict_json_rejects_duplicate_keys_at_every_depth() {
        assert!(strict_json(br#"{"kind":"event","kind":"response"}"#).is_err());
        assert!(strict_json(br#"{"outer":{"id":1,"id":2}}"#).is_err());
        assert!(strict_json(br#"{"too_large":9007199254740992}"#).is_err());
        assert_eq!(strict_json(br#"{"ok":[true,null,1]}"#).unwrap()["ok"][2], 1);
    }

    #[test]
    fn response_success_requires_one_object_result() {
        for response in [
            json!({"kind":"response", "id":"r", "result":true}),
            json!({"kind":"response", "id":"r", "result":{}, "error":{"code":"internal", "message":"bad"}}),
        ] {
            let (sender, receiver) = crossbeam_channel::bounded(1);
            sender.send(Ok(Frame::Control(response))).unwrap();
            assert!(matches!(
                wait_response(&receiver, "r", Duration::from_millis(10), None),
                Err(ProviderError::Protocol(_))
            ));
        }
    }

    #[test]
    fn response_wait_ignores_future_events_and_validates_progress() {
        let (sender, receiver) = crossbeam_channel::unbounded();
        sender
            .send(Ok(Frame::Control(json!({
                "kind":"event","event":"future.advisory","params":{"value":1}
            }))))
            .unwrap();
        sender
            .send(Ok(Frame::Control(json!({
                "kind":"event","event":"operation.progress","params":{
                    "operation_id":"prepare-1","phase":"download","completed":5,
                    "total":10,"unit":"bytes","message":"Downloading"
                }
            }))))
            .unwrap();
        sender
            .send(Ok(Frame::Control(json!({
                "kind":"response","id":"r","result":{"status":"ready"}
            }))))
            .unwrap();
        assert!(
            wait_response(&receiver, "r", Duration::from_millis(10), Some("prepare-1")).is_ok()
        );

        let (sender, receiver) = crossbeam_channel::bounded(1);
        sender
            .send(Ok(Frame::Control(json!({
                "kind":"event","event":"operation.progress","params":{
                    "operation_id":"wrong","phase":"download","completed":5,
                    "total":4,"unit":"bytes"
                }
            }))))
            .unwrap();
        assert!(matches!(
            wait_response(&receiver, "r", Duration::from_millis(10), Some("prepare-1")),
            Err(ProviderError::Protocol(_))
        ));
    }

    #[test]
    fn hello_rejects_terminal_control_characters() {
        let mut hello: HelloResult = serde_json::from_value(json!({
            "protocol":"utterpipe.tts", "version":2,"framing":"UTP2","max_slots":{"synthesis":1},
            "provider":{"slug":"fake", "name":"Fake", "vendor":"Tests", "version":"0.1.0"},
            "capabilities":["synthesis"],
            "audio_deliveries":[{"mode":"complete","format":"audio/wav;codec=pcm_s16le"}],
            "utterance_schema_profile":"utterpipe.utterance-options/1",
            "provider_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
            "management_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
            "catalogs":[],"import_kinds":[]
        })).unwrap();
        hello.provider.name = "Fake\u{1b}[31m".into();
        assert!(validate_hello(&hello, "fake", SessionKind::Runtime).is_err());
        hello.provider.name = "Fake".into();
        hello.audio_deliveries.push(json!({
            "mode":"complete",
            "format":"future\tformat"
        }));
        assert!(validate_hello(&hello, "fake", SessionKind::Runtime).is_err());
    }

    #[test]
    fn hello_requires_major_two_slots_and_no_unoffered_extensions() {
        let hello = |extra: Value| -> HelloResult {
            let mut value = json!({
                "protocol":"utterpipe.tts", "version":2,"framing":"UTP2",
                "provider":{"slug":"fake", "name":"Fake", "vendor":"Tests", "version":"0.1.0"},
                "capabilities":["synthesis"],
                "audio_deliveries":[{"mode":"complete","format":"audio/wav;codec=pcm_s16le"}],
                "utterance_schema_profile":"utterpipe.utterance-options/1",
                "provider_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
                "management_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
                "catalogs":[],"import_kinds":[]
            });
            for (key, item) in extra.as_object().unwrap() {
                value[key] = item.clone();
            }
            serde_json::from_value(value).unwrap()
        };
        let slots = json!({"max_slots":{"synthesis":4,"management":1}});
        assert_eq!(
            validate_hello(&hello(slots), "fake", SessionKind::Runtime)
                .unwrap()
                .1,
            4
        );
        // Inspect and management sessions do not depend on synthesis slots.
        assert!(validate_hello(&hello(json!({})), "fake", SessionKind::Inspect).is_ok());
        for bad in [
            json!({}),
            json!({"max_slots":{"synthesis":0}}),
            json!({"max_slots":{"synthesis":2,"other":1}}),
            json!({"max_slots":{"synthesis":2},"required_extensions":["x-thing"]}),
            json!({"max_slots":{"synthesis":2},"extensions":[{"name":"x-thing","version":1}]}),
            json!({"max_slots":{"synthesis":2},"version":1,"framing":"UTP1"}),
        ] {
            assert!(
                validate_hello(&hello(bad.clone()), "fake", SessionKind::Runtime).is_err(),
                "accepted {bad}"
            );
        }
    }

    #[test]
    fn hello_accepts_compressed_incremental_delivery() {
        let hello: HelloResult = serde_json::from_value(json!({
            "protocol":"utterpipe.tts", "version":2,"framing":"UTP2","max_slots":{"synthesis":1},
            "provider":{"slug":"fake", "name":"Fake", "vendor":"Tests", "version":"0.1.0"},
            "capabilities":["synthesis"],
            "audio_deliveries":[
                {"mode":"complete","format":"audio/wav;codec=pcm_s16le"},
                {"mode":"incremental","format":"audio/ogg;codecs=opus"}
            ],
            "utterance_schema_profile":"utterpipe.utterance-options/1",
            "provider_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
            "management_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
            "catalogs":[],"import_kinds":[]
        })).unwrap();
        validate_hello(&hello, "fake", SessionKind::Runtime).unwrap();
    }

    #[test]
    fn hello_ignores_well_formed_future_audio_pairs() {
        let hello: HelloResult = serde_json::from_value(json!({
            "protocol":"utterpipe.tts", "version":2,"framing":"UTP2","max_slots":{"synthesis":1},
            "provider":{"slug":"fake", "name":"Fake", "vendor":"Tests", "version":"0.1.0"},
            "capabilities":["synthesis","future.capability"],
            "audio_deliveries":[
                {"mode":"future","format":"audio/future"},
                {"mode":"complete","format":"audio/future"},
                {"mode":"complete","format":"audio/wav;codec=pcm_s16le"}
            ],
            "utterance_schema_profile":"utterpipe.utterance-options/1",
            "provider_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
            "management_options_schema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"properties":{}},
            "catalogs":[],"import_kinds":[]
        })).unwrap();
        assert_eq!(
            validate_hello(&hello, "fake", SessionKind::Runtime)
                .unwrap()
                .0
                .len(),
            1
        );
    }

    #[test]
    fn product_versions_use_semver_two_syntax() {
        for valid in ["0.1.0", "1.2.3-alpha.1+build-7", "10.0.0+abc"] {
            assert!(valid_semver(valid), "rejected {valid}");
        }
        for invalid in ["1", "1.2", "01.2.3", "1.2.3-01", "1.2.3+", "v1.2.3"] {
            assert!(!valid_semver(invalid), "accepted {invalid}");
        }
    }

    #[test]
    fn shutdown_result_requires_positive_acceptance() {
        assert!(validate_shutdown_result(json!({"accepted": true})).is_ok());
        assert!(validate_shutdown_result(json!({"accepted": false})).is_err());
        assert!(validate_shutdown_result(json!({})).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_job_is_created_with_kill_on_close() {
        let limits = kill_on_close_job_limits();
        assert_eq!(
            limits.BasicLimitInformation.LimitFlags,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        );
        let job = WindowsJobObject::new().unwrap();
        assert!(!job.handle.is_invalid());
    }

    fn utp2(kind: u8, flags: u8, stream: u32, length: u32, payload: &[u8]) -> Vec<u8> {
        let mut frame = b"UTP2".to_vec();
        frame.extend_from_slice(&[kind, flags, 0, 0]);
        frame.extend_from_slice(&stream.to_be_bytes());
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn frame_reader_checks_utp2_headers_before_payload() {
        let valid = utp2(DATA, END, 3, 2, b"ab");
        assert!(matches!(
            read_frame(&mut valid.as_slice()).unwrap(),
            Some(Frame::Data { stream: 3, flags: END, bytes }) if bytes == b"ab"
        ));
        let empty_end = utp2(DATA, END, 1, 0, b"");
        assert!(read_frame(&mut empty_end.as_slice()).is_ok());
        for (name, frame) in [
            ("UTP1 after hello", {
                let mut frame = utp2(CONTROL, 0, 0, 2, b"{}");
                frame[3] = b'1';
                frame
            }),
            ("reserved bytes", {
                let mut frame = utp2(CONTROL, 0, 0, 2, b"{}");
                frame[7] = 1;
                frame
            }),
            ("control on a stream", utp2(CONTROL, 0, 1, 2, b"{}")),
            ("oversized control", utp2(CONTROL, 0, 0, u32::MAX, b"")),
            ("host-parity stream", utp2(DATA, 0, 2, 1, b"x")),
            ("oversized data", utp2(DATA, 0, 1, 0x10_0001, b"")),
            ("ABORT with payload", utp2(DATA, ABORT, 1, 1, b"x")),
            ("END and ABORT", utp2(DATA, END | ABORT, 1, 0, b"")),
            ("empty without a flag", utp2(DATA, 0, 1, 0, b"")),
        ] {
            assert!(
                read_frame(&mut frame.as_slice()).is_err(),
                "accepted {name}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_handshake_terminates_and_reaps_provider() {
        let _turn = crate::test_support::engine_turn();
        let Some(interpreter) = crate::test_support::python() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("utterpipe-invalid");
        let source = format!(
            r#"#!{interpreter}
import json, os, struct, sys, time
with open(os.path.join(os.path.dirname(__file__), 'pid'), 'w') as output:
    output.write(str(os.getpid()))
header = sys.stdin.buffer.read(12)
size = struct.unpack('>I', header[8:12])[0]
sys.stdin.buffer.read(size)
payload = json.dumps({{'kind':'response','id':'hello','result':{{}}}}, separators=(',', ':')).encode()
sys.stdout.buffer.write(b'UTP1' + bytes([1,0,0,0]) + struct.pack('>I', len(payload)) + payload)
sys.stdout.buffer.flush()
time.sleep(60)
"#
        );
        fs::write(&executable, source).unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&executable, permissions).unwrap();

        assert!(
            Client::spawn(&executable, "invalid", SessionKind::Inspect, &[]).is_err(),
            "invalid hello unexpectedly completed the handshake"
        );
        let pid: i32 = fs::read_to_string(directory.path().join("pid"))
            .unwrap()
            .parse()
            .unwrap();
        // SAFETY: Signal zero only queries whether this recorded child PID exists.
        let child_still_exists = unsafe { libc::kill(pid, 0) } == 0;
        assert!(
            !child_still_exists,
            "provider remained alive or unreaped after handshake failure"
        );
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_rejects_a_nonzero_provider_exit() {
        let _turn = crate::test_support::engine_turn();
        let Some(interpreter) = crate::test_support::python() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("utterpipe-nonzero");
        let source = format!(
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
write({{'kind':'response','id':hello['id'],'result':{{'protocol':'utterpipe.tts','version':2,'framing':'UTP2','max_slots':{{'synthesis':1}},'provider':{{'slug':'nonzero','name':'Nonzero','vendor':'Tests','version':'0.1.0'}},'capabilities':['synthesis'],'audio_deliveries':[{{'mode':'complete','format':'audio/wav;codec=pcm_s16le'}}],'utterance_schema_profile':'utterpipe.utterance-options/1','provider_options_schema':schema,'management_options_schema':schema,'catalogs':[],'import_kinds':[]}}}}, True)
shutdown = read_frame()
write({{'kind':'response','id':shutdown['id'],'result':{{'accepted':True}}}})
assert read_frame() is None
sys.exit(7)
"#
        );
        fs::write(&executable, source).unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&executable, permissions).unwrap();

        let client = Client::spawn(&executable, "nonzero", SessionKind::Inspect, &[]).unwrap();
        assert!(matches!(client.shutdown(), Err(ProviderError::Process(_))));
    }

    /// A fake management engine in Python; `methods` adds `elif` branches
    /// (setting `result`, or `continue` after writing) before the default.
    #[cfg(unix)]
    fn fake_management_provider(
        interpreter: &str,
        directory: &Path,
        methods: &str,
    ) -> std::path::PathBuf {
        let executable = directory.join("utterpipe-fake");
        let source = format!(
            r#"#!{interpreter}
import json, struct, sys
started = False
def read_frame():
    header = sys.stdin.buffer.read(16 if started else 12)
    if not header: return None
    assert header[:4] == (b'UTP2' if started else b'UTP1') and header[4] == 1
    size = struct.unpack('>I', header[-4:])[0]
    return json.loads(sys.stdin.buffer.read(size))
def write(value):
    payload = json.dumps(value, separators=(',', ':')).encode()
    if started:
        sys.stdout.buffer.write(b'UTP2' + bytes([1,0,0,0]) + struct.pack('>II', 0, len(payload)) + payload)
    else:
        sys.stdout.buffer.write(b'UTP1' + bytes([1,0,0,0]) + struct.pack('>I', len(payload)) + payload)
    sys.stdout.buffer.flush()
while True:
    request = read_frame()
    if request is None: break
    method = request['method']
    if method == 'protocol.hello':
        schema = {{'$schema':'https://json-schema.org/draft/2020-12/schema','type':'object','additionalProperties':False,'properties':{{}}}}
        result = {{'protocol':'utterpipe.tts','version':2,'framing':'UTP2','max_slots':{{'synthesis':1,'management':1}},'provider':{{'slug':'fake','name':'Fake','vendor':'Tests','version':'0.1.0'}},'capabilities':['synthesis'],'audio_deliveries':[{{'mode':'complete','format':'audio/wav;codec=pcm_s16le'}}],'utterance_schema_profile':'utterpipe.utterance-options/1','provider_options_schema':schema,'management_options_schema':schema,'catalogs':[],'import_kinds':[]}}
        write({{'kind':'response','id':request['id'],'result':result}})
        started = True
        continue
    elif method == 'session.initialize': result = {{'ready':True}}
    elif method == 'provider.validate': result = {{'status':'ready','issues':[]}}
{methods}
    elif method == 'session.shutdown':
        write({{'kind':'response','id':request['id'],'result':{{'accepted':True}}}})
        assert read_frame() is None
        break
    else: result = {{'status':'ready'}}
    write({{'kind':'response','id':request['id'],'result':result}})
"#
        );
        fs::write(&executable, source).unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&executable, permissions).unwrap();
        executable
    }

    #[cfg(unix)]
    #[test]
    fn fake_provider_completes_management_handshake_initialize_validate_and_shutdown() {
        let _turn = crate::test_support::engine_turn();
        let Some(interpreter) = crate::test_support::python() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let executable = fake_management_provider(interpreter, directory.path(), "");

        let tts = TtsConfig {
            enabled: true,
            provider: crate::config::TtsProvider::Utterpipe(crate::config::UtterPipeTtsConfig {
                provider: "fake".into(),
                audio_deliveries: Vec::new(),
                provider_environment: Vec::new(),
                provider_options: toml::Table::new(),
                utterance_options: toml::Table::new(),
                agent_utterance_options: Vec::new(),
            }),
            maximum_characters: 300,
        };
        let mut client = Client::spawn(&executable, "fake", SessionKind::Management, &[]).unwrap();
        client
            .initialize(
                &tts,
                &directory.path().join("data"),
                &directory.path().join("cache"),
            )
            .unwrap();
        let validation = client
            .call("provider.validate", json!({}), crate::test_support::WAIT)
            .unwrap();
        assert_eq!(validation["status"], "ready");
        client.shutdown().unwrap();
    }

    /// Stop ends a download still running: the wait gives up, and shutting
    /// the engine down ends the download as cancelled, then the engine exits
    /// cleanly.
    #[cfg(unix)]
    #[test]
    fn a_stopped_download_ends_with_a_clean_shutdown() {
        let _turn = crate::test_support::engine_turn();
        let Some(interpreter) = crate::test_support::python() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        // The download never finishes on its own; shutdown cancels it.
        let methods = "    elif method == 'prepare.apply':
        applying = request['id']
        continue
    elif method == 'session.shutdown' and 'applying' in globals():
        write({'kind':'response','id':applying,'error':{'code':'cancelled','message':'cancelled'}})
        open(sys.argv[0] + '.cancelled', 'w').close()
        write({'kind':'response','id':request['id'],'result':{'accepted':True}})
        assert read_frame() is None
        break";
        let executable = fake_management_provider(interpreter, directory.path(), methods);
        let mut client = Client::spawn(&executable, "fake", SessionKind::Management, &[]).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopper = {
            let stop = stop.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                stop.store(true, Ordering::Relaxed);
            })
        };
        let id = client.next_request_id();
        let result = client.call_with_events_until(
            &id,
            "prepare.apply",
            json!({"plan_id":"p", "accepted_licenses":[], "operation_id":"prepare-1"}),
            crate::test_support::WAIT,
            Some(&stop),
        );
        stopper.join().unwrap();
        assert!(matches!(result, Err(ProviderError::Stopped)));
        client.shutdown_with_active(&HashSet::from([id])).unwrap();
        assert!(directory.path().join("utterpipe-fake.cancelled").exists());
    }
}
