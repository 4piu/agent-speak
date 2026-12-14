//! How agents address devices: by the ID, display name or
//! tag the user chose, never by a hardware identity or an address.
//!
//! - `device: "kitchen-tablet"` is one device, by its ID or, failing that,
//!   its display name (any case); `tag: "kitchen"` is every
//!   device carrying that tag that is listening now.
//! - Either may be an ordered list, so one call can fall back: the first
//!   entry that can play now gets the item. With `reach: "all"`, every
//!   entry that can play gets it instead.
//! - A call that names neither uses the default order the user set (the
//!   workspace's, or the profile's). With none set, the call must say where
//!   to play: nothing ever plays everywhere by accident.
//! - Agents see only the devices that can play now.
//! - A call reaches only the devices assigned to its workspace. A
//!   device outside it fails exactly like an unknown name, so an agent can't
//!   probe for devices it isn't allowed to use.
//! - When no entry can play, the call fails, naming each entry's reason.
//!   Nothing is held for later: the agent knows its own urgency.

use std::{
    collections::HashSet,
    fmt,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    config::{DeviceSummary, OutputsConfig, ServerOutputKind},
    playback::{OutputDevice, OutputTarget, list_output_devices, stream::DeviceStreams},
    store::{DeviceKind, SYSTEM_DEFAULT_HARDWARE_ID, Store, UserId, WorkspaceId},
};

/// How long one look at the host's outputs is reused.
const DISCOVERY_TTL: Duration = Duration::from_secs(3);

/// The most entries one list of destinations may hold.
pub const MAXIMUM_ENTRIES: usize = 16;

/// One place to play: a device, or every listening device with a tag. In
/// a profile or the store it is written `{ device = "…" }` or
/// `{ tag = "…" }`.
#[derive(
    Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Selector {
    Device(String),
    Tag(String),
}

/// Which entries of a list get the item.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// The first entry that can play now.
    #[default]
    First,
    /// Every entry that can play now.
    All,
}

impl Selector {
    /// The two optional tool arguments, each one name or a list: at most
    /// one of them set. `None` means neither: use the default order.
    pub fn from_arguments(
        device: Option<Vec<String>>,
        tag: Option<Vec<String>>,
    ) -> Result<Option<Vec<Self>>, SelectorError> {
        let entries: Vec<Self> = match (device, tag) {
            (Some(_), Some(_)) => return Err(SelectorError::Both),
            (Some(devices), None) => devices.into_iter().map(Self::Device).collect(),
            (None, Some(tags)) => tags.into_iter().map(Self::Tag).collect(),
            (None, None) => return Ok(None),
        };
        check_entries(&entries)?;
        Ok(Some(entries))
    }
}

/// A list of destinations holds 1 to [`MAXIMUM_ENTRIES`] entries.
pub fn check_entries(entries: &[Selector]) -> Result<(), SelectorError> {
    if entries.is_empty() {
        return Err(SelectorError::Empty);
    }
    if entries.len() > MAXIMUM_ENTRIES {
        return Err(SelectorError::TooMany);
    }
    Ok(())
}

impl fmt::Display for Selector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Agent-chosen text: keep it to one short line in error messages.
        let shown = |value: &str| -> String {
            let mut shown: String = value.chars().filter(|c| !c.is_control()).take(64).collect();
            if value.chars().count() > 64 {
                shown.push('…');
            }
            shown
        };
        match self {
            Self::Device(name) => write!(formatter, "device `{}`", shown(name)),
            Self::Tag(tag) => write!(formatter, "tag `{}`", shown(tag)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SelectorError {
    #[error("give `device` or `tag`, not both")]
    Both,
    #[error("give `device` or `tag`: no default order is set, so say where to play")]
    Neither,
    #[error("the list of devices or tags is empty")]
    Empty,
    #[error("give at most 16 devices or tags")]
    TooMany,
}

/// Where a device's audio goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// An audio output of the machine Agent Speak runs on.
    Server(OutputTarget),
    /// A browser device, by its store ID.
    Browser(i64),
}

/// One addressable device, as known right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// The ID: restricted characters, stable.
    pub name: String,
    /// The display name: free-form, may change.
    pub label: String,
    pub tags: Vec<String>,
    pub listening: bool,
    pub route: Route,
}

impl Device {
    fn carries(&self, tag: &str) -> bool {
        self.tags.iter().any(|carried| carried == tag)
    }
}

/// The devices a workspace's agents may use: those assigned to it. A
/// server output with no saved settings has no row to assign yet, and
/// counts as in the default workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    /// Without a store (stdio, desktop): everything.
    everything: bool,
    names: HashSet<String>,
    /// The IDs that have a stored row; the rest are unsaved outputs.
    stored: HashSet<String>,
    unsaved_outputs: bool,
}

impl Allowed {
    pub fn all() -> Self {
        Self {
            everything: true,
            ..Self::default()
        }
    }

    /// Nothing at all: what a failing store must mean.
    pub fn none() -> Self {
        Self::default()
    }

    /// Exactly these device IDs.
    pub fn only(names: impl IntoIterator<Item = String>) -> Self {
        Self {
            names: names.into_iter().collect(),
            ..Self::default()
        }
    }

    /// A workspace's assignments; `is_default` also admits unsaved outputs.
    pub fn assigned(
        names: impl IntoIterator<Item = String>,
        stored: impl IntoIterator<Item = String>,
        is_default: bool,
    ) -> Self {
        Self {
            everything: false,
            names: names.into_iter().collect(),
            stored: stored.into_iter().collect(),
            unsaved_outputs: is_default,
        }
    }

    pub fn permits(&self, device: &Device) -> bool {
        self.everything
            || self.names.contains(&device.name)
            || (self.unsaved_outputs
                && matches!(device.route, Route::Server(_))
                && !self.stored.contains(&device.name))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// Unknown, or outside the caller's workspace: the same answer for both.
    #[error("there is no {0}")]
    Unknown(Selector),
    #[error("no {0} is listening")]
    NothingListening(Selector),
    #[error("{0} is the display name of more than one device; use its ID")]
    Ambiguous(Selector),
    /// No entry of a list could play: each one's reason, in order.
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Each(Vec<ResolveError>),
}

impl ResolveError {
    /// For a list: `nothing_listening` when any entry might play later,
    /// else the first entry's reason.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "unknown_device",
            Self::NothingListening(_) => "nothing_listening",
            Self::Ambiguous(_) => "ambiguous_device",
            Self::Each(errors) => {
                if errors
                    .iter()
                    .any(|error| error.code() == "nothing_listening")
                {
                    "nothing_listening"
                } else {
                    errors.first().map_or("unknown_device", Self::code)
                }
            }
        }
    }
}

/// A workspace's default order as agents get it: its saved entries, then
/// every other device in the workspace by ID. Each device in a workspace
/// is in its order; the saved entries only arrange them.
pub fn whole_order(saved: Vec<Selector>, devices: &[Device], allowed: &Allowed) -> Vec<Selector> {
    let mut rest: Vec<&str> = devices
        .iter()
        .filter(|device| allowed.permits(device))
        .map(|device| device.name.as_str())
        .filter(|name| !saved.contains(&Selector::Device((*name).to_owned())))
        .collect();
    rest.sort_unstable();
    rest.dedup();
    let mut order = saved;
    order.extend(
        rest.into_iter()
            .map(|name| Selector::Device(name.to_owned())),
    );
    order
}

/// The listening devices a list of entries means: the first entry that
/// can play, or with [`Reach::All`] every one, each device once. Also the
/// entries used. Fails only when no entry can play.
pub fn resolve_list<'a, 'e>(
    devices: &'a [Device],
    allowed: &Allowed,
    entries: &'e [Selector],
    reach: Reach,
) -> Result<(Vec<&'a Device>, Vec<&'e Selector>), ResolveError> {
    let mut found: Vec<&Device> = Vec::new();
    let mut used = Vec::new();
    let mut errors = Vec::new();
    for entry in entries {
        match resolve(devices, allowed, entry) {
            Ok(listening) => {
                for device in listening {
                    if !found.iter().any(|seen| seen.name == device.name) {
                        found.push(device);
                    }
                }
                used.push(entry);
                if reach == Reach::First {
                    break;
                }
            }
            Err(error) => errors.push(error),
        }
    }
    if !found.is_empty() {
        return Ok((found, used));
    }
    Err(if errors.len() == 1 {
        errors.remove(0)
    } else {
        ResolveError::Each(errors)
    })
}

/// The listening devices a selector means, in directory order.
pub fn resolve<'a>(
    devices: &'a [Device],
    allowed: &Allowed,
    selector: &Selector,
) -> Result<Vec<&'a Device>, ResolveError> {
    let visible = devices.iter().filter(|device| allowed.permits(device));
    match selector {
        Selector::Device(name) => {
            // IDs are unique; the first wins should a server output and a
            // browser device ever share one. Then display names, any case.
            let visible: Vec<&Device> = visible.collect();
            let device = match visible.iter().find(|device| &device.name == name) {
                Some(device) => *device,
                None => {
                    let wanted = name.trim().to_lowercase();
                    let mut labelled = visible
                        .iter()
                        .filter(|device| device.label.to_lowercase() == wanted);
                    match (labelled.next(), labelled.next()) {
                        (Some(device), None) => *device,
                        (Some(_), Some(_)) => {
                            return Err(ResolveError::Ambiguous(selector.clone()));
                        }
                        _ => return Err(ResolveError::Unknown(selector.clone())),
                    }
                }
            };
            if device.listening {
                Ok(vec![device])
            } else {
                Err(ResolveError::NothingListening(selector.clone()))
            }
        }
        // A tag nobody carries is simply a tag with nothing listening.
        Selector::Tag(tag) => {
            let listening: Vec<_> = visible
                .filter(|device| device.carries(tag) && device.listening)
                .collect();
            if listening.is_empty() {
                Err(ResolveError::NothingListening(selector.clone()))
            } else {
                Ok(listening)
            }
        }
    }
}

/// Saved settings for one server output: from the
/// profile without `--web`, from the store with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputOverride {
    pub hardware_id: String,
    pub name: String,
    pub label: Option<String>,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub hidden: bool,
}

/// One audio output of the server host, as the web UI shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerOutput {
    pub hardware_id: String,
    pub name: String,
    /// The display name given, if any.
    pub label: Option<String>,
    /// The OS's own name for it, while connected.
    pub os_name: Option<String>,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub hidden: bool,
    pub connected: bool,
    /// The OS's default output right now (shown, never used for routing).
    pub is_default: bool,
    /// Whether settings are saved for it; a new discovery has none.
    pub saved: bool,
}

impl ServerOutput {
    /// The key the web UI uses for it.
    pub fn key(&self) -> &str {
        &self.hardware_id
    }

    /// What people see: the display name given, else the OS's name, else
    /// the ID.
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .or(self.os_name.as_deref())
            .unwrap_or(&self.name)
    }

    fn device(&self) -> Device {
        Device {
            name: self.name.clone(),
            label: self.display_name().to_owned(),
            tags: self.tags.clone(),
            listening: self.connected,
            route: Route::Server(OutputTarget::DeviceId(self.hardware_id.clone())),
        }
    }
}

/// What the host can play to now, with saved settings applied: saved
/// outputs (connected or not), then newly discovered hardware, switched
/// off, under a suggested name. The OS's default output is marked. Until
/// any output has settings, the OS's default output is on, so a first
/// start needs no setup.
pub fn merge_outputs(
    overrides: &[OutputOverride],
    discovered: &[OutputDevice],
) -> Vec<ServerOutput> {
    let found = |id: &str| discovered.iter().find(|output| output.device_id == id);
    let mut outputs: Vec<ServerOutput> = overrides
        .iter()
        .map(|saved| ServerOutput {
            hardware_id: saved.hardware_id.clone(),
            name: saved.name.clone(),
            label: saved.label.clone(),
            os_name: found(&saved.hardware_id).map(|output| output.name.clone()),
            tags: saved.tags.clone(),
            enabled: saved.enabled,
            hidden: saved.hidden,
            connected: found(&saved.hardware_id).is_some(),
            is_default: found(&saved.hardware_id).is_some_and(|output| output.is_default),
            saved: true,
        })
        .collect();
    let mut used: HashSet<String> = outputs.iter().map(|output| output.name.clone()).collect();
    for (index, found) in discovered.iter().enumerate() {
        if outputs
            .iter()
            .any(|output| output.hardware_id == found.device_id)
        {
            continue;
        }
        let name = unique_device_alias(&found.name, index + 1, &mut used);
        used.insert(name.clone());
        outputs.push(ServerOutput {
            hardware_id: found.device_id.clone(),
            name,
            label: None,
            os_name: Some(found.name.clone()),
            tags: Vec::new(),
            enabled: overrides.is_empty() && found.is_default,
            hidden: false,
            connected: true,
            is_default: found.is_default,
            saved: false,
        });
    }
    outputs
}

/// Debug builds only: stand-in hardware for the integration tests, as
/// `id|OS name[|default]` entries separated by `;`, from
/// `AGENT_SPEAK_TEST_OUTPUTS`.
#[cfg(debug_assertions)]
fn test_outputs() -> Option<Vec<OutputDevice>> {
    let value = std::env::var("AGENT_SPEAK_TEST_OUTPUTS").ok()?;
    Some(
        value
            .split(';')
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let mut parts = entry.split('|');
                OutputDevice {
                    device_id: parts.next().unwrap_or_default().to_owned(),
                    name: parts.next().unwrap_or_default().to_owned(),
                    is_default: parts.next() == Some("default"),
                }
            })
            .collect(),
    )
}

type Discover = dyn Fn() -> Vec<OutputDevice> + Send + Sync;
/// The last look at the host's outputs, and when it was taken.
type Discovered = Arc<Mutex<Option<(Instant, Arc<[OutputDevice]>)>>>;

/// The two device groups' switches on Devices: off, a
/// group's devices are out of agents' reach. Both start on.
#[derive(Debug)]
pub struct DeviceGroups {
    this_computer: AtomicBool,
    browsers: AtomicBool,
}

impl Default for DeviceGroups {
    fn default() -> Self {
        Self {
            this_computer: AtomicBool::new(true),
            browsers: AtomicBool::new(true),
        }
    }
}

impl DeviceGroups {
    pub fn this_computer(&self) -> bool {
        self.this_computer.load(Ordering::Relaxed)
    }

    pub fn browsers(&self) -> bool {
        self.browsers.load(Ordering::Relaxed)
    }

    pub fn set(&self, this_computer: bool, browsers: bool) {
        self.this_computer.store(this_computer, Ordering::Relaxed);
        self.browsers.store(browsers, Ordering::Relaxed);
    }
}

/// Every device an agent could address: the host's outputs that are
/// switched on, then, in web mode, the user's browser devices that are.
#[derive(Clone)]
pub struct DeviceDirectory {
    profile: Arc<[OutputOverride]>,
    store: Arc<OnceLock<Arc<Store>>>,
    streams: DeviceStreams,
    discover: Arc<Discover>,
    discovered: Discovered,
    groups: Arc<DeviceGroups>,
}

impl DeviceDirectory {
    pub fn new(outputs: &OutputsConfig, streams: DeviceStreams) -> Self {
        #[cfg(debug_assertions)]
        if let Some(outputs_for_tests) = test_outputs() {
            return Self::with_discovery(outputs, streams, move || outputs_for_tests.clone());
        }
        Self::with_discovery(outputs, streams, || {
            list_output_devices().unwrap_or_default()
        })
    }

    /// With a stand-in for the host's output list (tests).
    pub fn with_discovery(
        outputs: &OutputsConfig,
        streams: DeviceStreams,
        discover: impl Fn() -> Vec<OutputDevice> + Send + Sync + 'static,
    ) -> Self {
        // A `system_default` entry no longer names a device; the startup
        // notice says so.
        let profile = outputs
            .devices
            .iter()
            .filter(|output| output.kind == ServerOutputKind::Device)
            .filter_map(|output| {
                Some(OutputOverride {
                    hardware_id: output.device_id.clone()?,
                    name: output.name.clone(),
                    label: output.label.clone(),
                    tags: output.tags.clone(),
                    enabled: output.enabled,
                    hidden: false,
                })
            })
            .collect();
        Self {
            profile,
            store: Arc::default(),
            streams,
            discover: Arc::new(discover),
            discovered: Arc::default(),
            groups: Arc::default(),
        }
    }

    /// The group switches (web mode's Devices page).
    pub fn groups(&self) -> &DeviceGroups {
        &self.groups
    }

    /// Web mode: output settings, browser devices and workspace limits come
    /// from the store; the profile's output list is no longer used.
    pub fn attach_store(&self, store: Arc<Store>) {
        let _ = self.store.set(store);
    }

    /// The store, on a web server.
    pub fn store(&self) -> Option<Arc<Store>> {
        self.store.get().cloned()
    }

    fn discovered(&self) -> Arc<[OutputDevice]> {
        let mut cache = self
            .discovered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, outputs)) = cache.as_ref()
            && at.elapsed() < DISCOVERY_TTL
        {
            return outputs.clone();
        }
        let outputs: Arc<[OutputDevice]> = (self.discover)().into();
        *cache = Some((Instant::now(), outputs.clone()));
        outputs
    }

    fn overrides_from_store(
        store: &Store,
        user: UserId,
    ) -> crate::store::Result<Vec<OutputOverride>> {
        Ok(store
            .user(user)
            .devices()?
            .into_iter()
            .filter(|device| device.kind == DeviceKind::Server)
            .filter_map(|device| {
                // Settings saved for the former System default device are
                // kept in the store but no longer name an output.
                let hardware_id = device
                    .hardware_id
                    .filter(|id| id != SYSTEM_DEFAULT_HARDWARE_ID)?;
                Some(OutputOverride {
                    hardware_id,
                    name: device.name,
                    label: device.label,
                    tags: device.tags,
                    enabled: device.enabled,
                    hidden: device.hidden,
                })
            })
            .collect())
    }

    /// The host's outputs with their settings, for the web UI. `None` is
    /// the owner (or, without a store, the profile).
    pub async fn server_outputs(&self, user: Option<UserId>) -> Vec<ServerOutput> {
        let directory = self.clone();
        tokio::task::spawn_blocking(move || {
            let discovered = directory.discovered();
            let overrides = match directory.store.get() {
                None => directory.profile.to_vec(),
                Some(store) => {
                    let user = match user {
                        Some(user) => Ok(user),
                        None => store.ensure_owner().map(|owner| owner.id),
                    };
                    match user.and_then(|user| Self::overrides_from_store(store, user)) {
                        Ok(overrides) => overrides,
                        Err(error) => {
                            tracing::warn!(%error, "output settings unavailable");
                            Vec::new()
                        }
                    }
                }
            };
            merge_outputs(&overrides, &discovered)
        })
        .await
        .unwrap_or_default()
    }

    /// The devices now, and what the caller's workspace may use. `None`
    /// is a local caller: the owner's `default` workspace.
    pub async fn snapshot(&self, caller: Option<(UserId, WorkspaceId)>) -> (Vec<Device>, Allowed) {
        let Some(store) = self.store.get().cloned() else {
            let outputs = self.server_outputs(None).await;
            let this_computer = self.groups.this_computer();
            let devices = outputs
                .iter()
                .filter(|output| this_computer && output.enabled)
                .map(ServerOutput::device)
                .collect();
            return (devices, Allowed::all());
        };
        let directory = self.clone();
        let found = tokio::task::spawn_blocking(move || -> crate::store::Result<_> {
            let (user, workspace) = match caller {
                Some((user, workspace)) => (user, store.user(user).workspace_by_id(workspace)?),
                None => {
                    let user = store.ensure_owner()?.id;
                    (user, store.user(user).default_workspace()?)
                }
            };
            let stored_names = store
                .user(user)
                .devices()?
                .into_iter()
                .map(|device| device.name);
            let allowed = Allowed::assigned(
                workspace.device_names()?,
                stored_names,
                workspace.info()?.is_default,
            );
            let outputs = merge_outputs(
                &Self::overrides_from_store(&store, user)?,
                &directory.discovered(),
            );
            Ok((outputs, store.user(user).devices()?, allowed))
        })
        .await;
        match found {
            Ok(Ok((outputs, stored, allowed))) => {
                let this_computer = self.groups.this_computer();
                let browsers = self.groups.browsers();
                let mut devices: Vec<Device> = outputs
                    .iter()
                    .filter(|output| this_computer && output.enabled)
                    .map(ServerOutput::device)
                    .collect();
                devices.extend(
                    stored
                        .into_iter()
                        .filter(|device| {
                            browsers && device.kind == DeviceKind::Browser && device.enabled
                        })
                        .map(|device| Device {
                            label: device.label.unwrap_or_else(|| device.name.clone()),
                            name: device.name,
                            tags: device.tags,
                            // Connected, and the page can play.
                            listening: self.streams.is_listening(device.id),
                            route: Route::Browser(device.id),
                        }),
                );
                (devices, allowed)
            }
            // The store failing must not widen access: nothing is reachable.
            _ => (Vec::new(), Allowed::none()),
        }
    }
}

/// What `get_audio_capabilities` shows: the allowed devices that can play
/// now.
pub fn summaries(devices: &[Device], allowed: &Allowed) -> Vec<DeviceSummary> {
    devices
        .iter()
        .filter(|device| allowed.permits(device) && device.listening)
        .map(|device| DeviceSummary {
            id: device.name.clone(),
            name: device.label.clone(),
            tags: device.tags.clone(),
        })
        .collect()
}

/// A valid, unused device name made from an OS display name.
pub(crate) fn unique_device_alias(
    name: &str,
    fallback_number: usize,
    used: &mut HashSet<String>,
) -> String {
    let mut base = String::new();
    let mut separator_pending = false;
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            if separator_pending && !base.is_empty() && base.len() < 64 {
                base.push('-');
            }
            separator_pending = false;
            if base.len() < 64 {
                base.push(character.to_ascii_lowercase());
            }
        } else {
            separator_pending = true;
        }
    }
    while base.ends_with('-') {
        base.pop();
    }
    if base.is_empty() {
        base = format!("device-{fallback_number}");
    }

    let mut alias = base.clone();
    let mut suffix_number = 2;
    while used.contains(&alias) {
        let suffix = format!("-{suffix_number}");
        let prefix_length = 64 - suffix.len();
        alias = format!("{}{}", &base[..base.len().min(prefix_length)], suffix);
        suffix_number += 1;
    }
    used.insert(alias.clone());
    alias
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, tags: &[&str], listening: bool) -> Device {
        Device {
            name: name.into(),
            label: name.into(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            listening,
            route: Route::Browser(0),
        }
    }

    fn names(found: Result<Vec<&Device>, ResolveError>) -> Vec<String> {
        found
            .unwrap()
            .into_iter()
            .map(|device| device.name.clone())
            .collect()
    }

    #[test]
    fn arguments_become_a_list_of_entries() {
        let one = |name: &str| Some(vec![name.to_owned()]);
        assert_eq!(
            Selector::from_arguments(one("phone"), None),
            Ok(Some(vec![Selector::Device("phone".into())]))
        );
        assert_eq!(
            Selector::from_arguments(None, Some(vec!["kitchen".into(), "office".into()])),
            Ok(Some(vec![
                Selector::Tag("kitchen".into()),
                Selector::Tag("office".into())
            ]))
        );
        assert_eq!(
            Selector::from_arguments(one("phone"), one("kitchen")),
            Err(SelectorError::Both)
        );
        assert_eq!(
            Selector::from_arguments(Some(Vec::new()), None),
            Err(SelectorError::Empty)
        );
        assert_eq!(
            Selector::from_arguments(Some(vec!["a".into(); MAXIMUM_ENTRIES + 1]), None),
            Err(SelectorError::TooMany)
        );
    }

    /// The first entry that can play gets the item; `all` gives it to every
    /// entry that can, each device once. Unknown names are passed over.
    #[test]
    fn a_list_falls_back_in_order_or_reaches_all() {
        let devices = [
            device("desk", &["office"], true),
            device("phone", &["office"], true),
            device("tablet", &["kitchen"], false),
        ];
        let all = Allowed::all();
        let device_entry = |name: &str| Selector::Device(name.into());
        let entries = [
            device_entry("tablet"),
            device_entry("garage"),
            device_entry("phone"),
            Selector::Tag("office".into()),
        ];
        let names = |found: (Vec<&Device>, Vec<&Selector>)| -> Vec<String> {
            found.0.iter().map(|device| device.name.clone()).collect()
        };
        assert_eq!(
            names(resolve_list(&devices, &all, &entries, Reach::First).unwrap()),
            ["phone"]
        );
        assert_eq!(
            names(resolve_list(&devices, &all, &entries, Reach::All).unwrap()),
            ["phone", "desk"]
        );
    }

    /// Every device in a workspace is in its default order: the saved
    /// entries come first, then the rest of the workspace's devices by ID.
    /// Devices outside the workspace never join.
    #[test]
    fn a_workspace_order_holds_all_its_devices() {
        let devices = [
            device("tablet", &[], true),
            device("desk", &[], true),
            device("phone", &[], false),
            device("garage", &[], true),
        ];
        let allowed = Allowed::only(["tablet".into(), "desk".into(), "phone".into()]);
        let saved = vec![
            Selector::Device("phone".into()),
            Selector::Tag("office".into()),
        ];
        assert_eq!(
            whole_order(saved, &devices, &allowed),
            [
                Selector::Device("phone".into()),
                Selector::Tag("office".into()),
                Selector::Device("desk".into()),
                Selector::Device("tablet".into()),
            ]
        );
    }

    /// When no entry can play, the call fails with each entry's reason;
    /// it may work later if any entry only has nothing listening.
    #[test]
    fn a_list_that_cannot_play_names_each_reason() {
        let devices = [device("tablet", &["kitchen"], false)];
        let all = Allowed::all();
        let entries = [
            Selector::Device("garage".into()),
            Selector::Device("tablet".into()),
        ];
        let error = resolve_list(&devices, &all, &entries, Reach::First).unwrap_err();
        assert_eq!(error.code(), "nothing_listening");
        assert_eq!(
            error.to_string(),
            "there is no device `garage`; no device `tablet` is listening"
        );
        let unknown = [Selector::Device("garage".into())];
        let error = resolve_list(&devices, &all, &unknown, Reach::All).unwrap_err();
        assert_eq!(
            error,
            ResolveError::Unknown(Selector::Device("garage".into()))
        );
    }

    #[test]
    fn names_and_tags_resolve_to_listening_devices() {
        let devices = [
            device("desk", &["default", "office"], true),
            device("phone", &["default"], true),
            device("tablet", &["kitchen", "default"], false),
        ];
        let all = Allowed::all();
        let tag = |tag: &str| Selector::Tag(tag.into());
        assert_eq!(
            names(resolve(&devices, &all, &tag("default"))),
            ["desk", "phone"]
        );
        assert_eq!(
            names(resolve(&devices, &all, &Selector::Device("phone".into()))),
            ["phone"]
        );
        assert_eq!(
            resolve(&devices, &all, &tag("kitchen")),
            Err(ResolveError::NothingListening(tag("kitchen")))
        );
        assert_eq!(
            resolve(&devices, &all, &Selector::Device("tablet".into())),
            Err(ResolveError::NothingListening(Selector::Device(
                "tablet".into()
            )))
        );
        assert_eq!(
            resolve(&devices, &all, &tag("nobody-has-this")),
            Err(ResolveError::NothingListening(tag("nobody-has-this")))
        );
        assert_eq!(
            resolve(&devices, &all, &Selector::Device("garage".into())),
            Err(ResolveError::Unknown(Selector::Device("garage".into())))
        );
    }

    #[test]
    fn a_call_without_a_destination_uses_the_default_order() {
        assert_eq!(Selector::from_arguments(None, None), Ok(None));
        assert_eq!(
            Selector::from_arguments(Some(vec!["a".into()]), Some(vec!["b".into()])),
            Err(SelectorError::Both)
        );
        // `default` is an ordinary tag now.
        let devices = [device("desk", &["office"], true)];
        let error =
            resolve(&devices, &Allowed::all(), &Selector::Tag("default".into())).unwrap_err();
        assert_eq!(error.code(), "nothing_listening");
    }

    #[test]
    fn a_device_is_found_by_its_id_or_its_display_name() {
        let mut ipad = device("kitchen-ipad", &[], true);
        ipad.label = "Kitchen iPad".into();
        let mut hdmi_1 = device("hdmi-1", &[], true);
        hdmi_1.label = "HDMI".into();
        let mut hdmi_2 = device("hdmi-2", &[], true);
        hdmi_2.label = "HDMI".into();
        let devices = [ipad, hdmi_1, hdmi_2];
        let all = Allowed::all();
        let by = |name: &str| resolve(&devices, &all, &Selector::Device(name.into()));
        assert_eq!(names(by("kitchen-ipad")), ["kitchen-ipad"]);
        assert_eq!(names(by("kitchen ipad")), ["kitchen-ipad"], "any case");
        assert_eq!(names(by("hdmi-2")), ["hdmi-2"], "an ID is never ambiguous");
        assert_eq!(by("HDMI").unwrap_err().code(), "ambiguous_device");
        assert_eq!(by("garage").unwrap_err().code(), "unknown_device");
        let summary = summaries(&devices, &all);
        assert_eq!(
            (summary[0].id.as_str(), summary[0].name.as_str()),
            ("kitchen-ipad", "Kitchen iPad")
        );
    }

    #[test]
    fn a_device_outside_the_workspace_looks_unknown() {
        let devices = [
            device("desk", &["office", "default"], true),
            device("kitchen-tablet", &["kitchen", "default"], true),
        ];
        let work = Allowed::only(["desk".to_owned()]);
        let outside = Selector::Device("kitchen-tablet".into());
        let unknown = Selector::Device("no-such-device".into());
        assert_eq!(
            resolve(&devices, &work, &outside).unwrap_err().to_string(),
            "there is no device `kitchen-tablet`"
        );
        assert_eq!(
            resolve(&devices, &work, &outside).unwrap_err().code(),
            resolve(&devices, &work, &unknown).unwrap_err().code()
        );
        // Tags only reach the devices in the workspace.
        assert_eq!(
            names(resolve(&devices, &work, &Selector::Tag("default".into()))),
            ["desk"]
        );
        // Capabilities list only what the workspace may use.
        let shown = summaries(&devices, &work);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "desk");

        let by_name = Allowed::only(["kitchen-tablet".to_owned()]);
        assert_eq!(
            names(resolve(&devices, &by_name, &outside)),
            ["kitchen-tablet"]
        );
    }

    #[tokio::test]
    async fn the_directory_follows_browser_devices_and_workspace_limits() {
        let streams = DeviceStreams::default();
        let directory =
            DeviceDirectory::with_discovery(&OutputsConfig::default(), streams.clone(), Vec::new);
        let (devices, _) = directory.snapshot(None).await;
        assert!(devices.is_empty(), "no hardware, no browsers: nothing");

        let store = Arc::new(Store::open_in_memory().unwrap());
        directory.attach_store(store.clone());
        let owner = store.ensure_owner().unwrap();
        let (phone, _) = store
            .user(owner.id)
            .add_browser_device("phone", &["default", "pocket"])
            .unwrap();
        let (devices, allowed) = directory.snapshot(None).await;
        assert!(
            summaries(&devices, &allowed).is_empty(),
            "agents see only devices that can play now: no connection yet"
        );
        // A connection subscribing makes it listen; dropping it stops that.
        let connection = streams.subscribe(phone.id).unwrap();
        let (live, live_allowed) = directory.snapshot(None).await;
        assert_eq!(
            summaries(&live, &live_allowed)
                .iter()
                .map(|device| device.id.as_str())
                .collect::<Vec<_>>(),
            ["phone"]
        );
        assert_eq!(
            names(resolve(
                &live,
                &live_allowed,
                &Selector::Tag("pocket".into())
            )),
            ["phone"]
        );
        drop(connection);
        assert_eq!(
            resolve(&devices, &allowed, &Selector::Device("phone".into())),
            Err(ResolveError::NothingListening(Selector::Device(
                "phone".into()
            )))
        );

        store.user(owner.id).remove_device(&phone.name).unwrap();
        let (devices, _) = directory.snapshot(None).await;
        assert!(devices.is_empty());
    }

    fn found(id: &str, name: &str, is_default: bool) -> OutputDevice {
        OutputDevice {
            device_id: id.into(),
            name: name.into(),
            is_default,
        }
    }

    #[test]
    fn outputs_are_discovered_and_saved_settings_survive_unplugging() {
        let hdmi = OutputOverride {
            hardware_id: "pulse:hdmi".into(),
            name: "tv".into(),
            label: None,
            tags: vec!["lounge".into()],
            enabled: true,
            hidden: false,
        };
        let discovered = [
            found("pulse:speakers", "Built-in Audio Analog Stereo", true),
            found("pulse:hdmi", "HDMI / DisplayPort 1", false),
            found("pulse:usb", "USB Headset", false),
        ];
        let outputs = merge_outputs(std::slice::from_ref(&hdmi), &discovered);
        let summary: Vec<_> = outputs
            .iter()
            .map(|output| {
                (
                    output.name.as_str(),
                    output.enabled,
                    output.connected,
                    output.saved,
                    output.is_default,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("tv", true, true, true, false),
                ("built-in-audio-analog-stereo", false, true, false, true),
                ("usb-headset", false, true, false, false),
            ],
            "no System default device; the OS default is only marked; new hardware off"
        );
        assert_eq!(
            outputs[1].os_name.as_deref(),
            Some("Built-in Audio Analog Stereo")
        );

        // Unplugged: still listed with its settings, not connected.
        let outputs = merge_outputs(&[hdmi], &discovered[..1]);
        assert_eq!(outputs[0].name, "tv");
        assert!(!outputs[0].connected && outputs[0].enabled);
        assert_eq!(outputs[0].os_name, None);
        // No hardware at all: nothing to offer.
        assert!(merge_outputs(&[], &[]).is_empty());
    }

    #[tokio::test]
    async fn agents_reach_only_switched_on_connected_outputs() {
        let streams = DeviceStreams::default();
        let plugged = Arc::new(Mutex::new(true));
        let discovery = plugged.clone();
        let directory =
            DeviceDirectory::with_discovery(&OutputsConfig::default(), streams, move || {
                let mut outputs = vec![found("pulse:usb", "USB Headset", false)];
                if *discovery.lock().unwrap() {
                    outputs.push(found("pulse:hdmi", "HDMI", false));
                }
                outputs
            });
        let store = Arc::new(Store::open_in_memory().unwrap());
        directory.attach_store(store.clone());
        let owner = store.ensure_owner().unwrap();
        store
            .user(owner.id)
            .save_server_output(&crate::store::ServerOutputSettings {
                hardware_id: "pulse:hdmi".into(),
                name: "tv".into(),
                label: None,
                tags: vec!["lounge".into()],
                enabled: true,
                hidden: false,
            })
            .unwrap();
        let (devices, allowed) = directory.snapshot(None).await;
        assert_eq!(
            summaries(&devices, &allowed)
                .iter()
                .map(|device| device.id.as_str())
                .collect::<Vec<_>>(),
            ["tv"],
            "the switched-off USB headset isn't offered to agents"
        );
        assert_eq!(directory.server_outputs(None).await.len(), 2);

        *plugged.lock().unwrap() = false;
        *directory.discovered.lock().unwrap() = None;
        let (devices, allowed) = directory.snapshot(None).await;
        assert_eq!(
            resolve(&devices, &allowed, &Selector::Tag("lounge".into())),
            Err(ResolveError::NothingListening(Selector::Tag(
                "lounge".into()
            ))),
            "unplugged: known, but nothing listening"
        );
    }

    #[tokio::test]
    async fn a_profile_naming_no_outputs_plays_on_the_os_default() {
        let directory = DeviceDirectory::with_discovery(
            &OutputsConfig::default(),
            DeviceStreams::default(),
            || {
                vec![
                    found("pulse:speakers", "Speakers", true),
                    found("pulse:usb", "USB Headset", false),
                ]
            },
        );
        let (devices, allowed) = directory.snapshot(None).await;
        assert_eq!(
            summaries(&devices, &allowed)
                .iter()
                .map(|device| device.id.as_str())
                .collect::<Vec<_>>(),
            ["speakers"]
        );
    }

    #[tokio::test]
    async fn switched_off_devices_and_groups_are_out_of_reach() {
        let streams = DeviceStreams::default();
        let directory =
            DeviceDirectory::with_discovery(&OutputsConfig::default(), streams.clone(), || {
                vec![found("pulse:speakers", "Speakers", true)]
            });
        let store = Arc::new(Store::open_in_memory().unwrap());
        directory.attach_store(store.clone());
        let owner = store.ensure_owner().unwrap();
        let (phone, _) = store
            .user(owner.id)
            .add_named_browser_device("phone", None, &[])
            .unwrap();
        let _listening = streams.subscribe(phone.id).unwrap();
        let reachable = |directory: DeviceDirectory| async move {
            let (devices, allowed) = directory.snapshot(None).await;
            summaries(&devices, &allowed)
                .into_iter()
                .map(|device| device.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(reachable(directory.clone()).await, ["speakers", "phone"]);

        store
            .user(owner.id)
            .set_device_enabled("phone", false)
            .unwrap();
        assert_eq!(
            reachable(directory.clone()).await,
            ["speakers"],
            "the phone is off"
        );
        store
            .user(owner.id)
            .set_device_enabled("phone", true)
            .unwrap();

        directory.groups().set(false, true);
        assert_eq!(
            reachable(directory.clone()).await,
            ["phone"],
            "This computer is off"
        );
        directory.groups().set(true, false);
        assert_eq!(
            reachable(directory.clone()).await,
            ["speakers"],
            "Browsers are off"
        );
        assert!(
            store
                .user(owner.id)
                .set_device_enabled("speakers", false)
                .is_err(),
            "server outputs switch through their settings"
        );
    }

    #[test]
    fn selectors_in_messages_are_one_short_line() {
        let long = format!("evil\n{}", "x".repeat(100));
        let shown = Selector::Device(long).to_string();
        assert!(!shown.contains('\n'));
        assert!(shown.chars().count() < 80);
    }
}
