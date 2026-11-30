//! How agents address devices (design.md §5): by the name or tag the user
//! chose, never by a hardware identity or an address.
//!
//! - `device: "kitchen-tablet"` is one device; `tag: "kitchen"` is every
//!   device carrying that tag that is listening now. No selector means the
//!   reserved tag `default`.
//! - A workspace may be limited to some names and tags (§11). A device name
//!   outside that list fails exactly like an unknown name, so an agent can't
//!   probe for devices it isn't allowed to use.
//! - Nothing listening is its own error, naming the selector. There's no
//!   holding or falling back: the agent knows its own urgency.

use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, OnceLock},
};

use crate::{
    config::{DEFAULT_TAG, DeviceSummary, OutputsConfig, ServerOutputConfig, ServerOutputKind},
    playback::{OutputTarget, stream::DeviceStreams},
    store::{DEFAULT_WORKSPACE, DeviceKind, Store, UserId, WorkspaceId},
};

/// What an agent asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    Device(String),
    Tag(String),
}

impl Selector {
    /// The two optional tool arguments, at most one of them set.
    pub fn from_arguments(
        device: Option<String>,
        tag: Option<String>,
    ) -> Result<Self, SelectorError> {
        match (device, tag) {
            (Some(_), Some(_)) => Err(SelectorError::Both),
            (Some(device), None) => Ok(Self::Device(device)),
            (None, Some(tag)) => Ok(Self::Tag(tag)),
            (None, None) => Ok(Self::Tag(DEFAULT_TAG.to_owned())),
        }
    }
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
    pub name: String,
    pub tags: Vec<String>,
    pub listening: bool,
    pub route: Route,
}

impl Device {
    /// A server output from the profile. It's always ready: whether the
    /// hardware is really there shows when playback opens it.
    pub fn server_output(output: &ServerOutputConfig) -> Self {
        let target = match (output.kind, &output.device_id) {
            (ServerOutputKind::Device, Some(id)) => OutputTarget::DeviceId(id.clone()),
            _ => OutputTarget::SystemDefault,
        };
        Self {
            name: output.name.clone(),
            tags: output.tags.clone(),
            listening: true,
            route: Route::Server(target),
        }
    }

    fn carries(&self, tag: &str) -> bool {
        self.tags.iter().any(|carried| carried == tag)
    }
}

/// The device names and tags a workspace's agents may use. Empty means all
/// of the user's devices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    names: HashSet<String>,
    tags: HashSet<String>,
}

impl Allowed {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn only(
        names: impl IntoIterator<Item = String>,
        tags: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            names: names.into_iter().collect(),
            tags: tags.into_iter().collect(),
        }
    }

    pub fn permits(&self, device: &Device) -> bool {
        (self.names.is_empty() && self.tags.is_empty())
            || self.names.contains(&device.name)
            || device.tags.iter().any(|tag| self.tags.contains(tag))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// Unknown, or outside the caller's workspace: the same answer for both.
    #[error("there is no {0}")]
    Unknown(Selector),
    #[error("no {0} is listening")]
    NothingListening(Selector),
}

impl ResolveError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "unknown_device",
            Self::NothingListening(_) => "nothing_listening",
        }
    }
}

/// The listening devices a selector means, in directory order.
pub fn resolve<'a>(
    devices: &'a [Device],
    allowed: &Allowed,
    selector: &Selector,
) -> Result<Vec<&'a Device>, ResolveError> {
    let mut visible = devices.iter().filter(|device| allowed.permits(device));
    match selector {
        Selector::Device(name) => {
            // Names are unique; the first wins should a server output and a
            // browser device ever share one.
            let device = visible
                .find(|device| &device.name == name)
                .ok_or_else(|| ResolveError::Unknown(selector.clone()))?;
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

/// Every device an agent could address: the server outputs from the
/// profile, then, in web mode, the user's browser devices.
#[derive(Clone)]
pub struct DeviceDirectory {
    server: Arc<[Device]>,
    store: Arc<OnceLock<Arc<Store>>>,
    streams: DeviceStreams,
}

impl DeviceDirectory {
    /// The server outputs' names, which browser devices can't take.
    pub fn server_names(&self) -> Vec<String> {
        self.server
            .iter()
            .map(|device| device.name.clone())
            .collect()
    }

    pub fn new(outputs: &OutputsConfig, streams: DeviceStreams) -> Self {
        Self {
            server: outputs.devices.iter().map(Device::server_output).collect(),
            store: Arc::default(),
            streams,
        }
    }

    /// Web mode: browser devices and workspace limits come from the store.
    pub fn attach_store(&self, store: Arc<Store>) {
        let _ = self.store.set(store);
    }

    /// The devices now, and what the caller's workspace may use. `None`
    /// is a local caller: the owner's `default` workspace.
    pub async fn snapshot(&self, caller: Option<(UserId, WorkspaceId)>) -> (Vec<Device>, Allowed) {
        let mut devices = self.server.to_vec();
        let Some(store) = self.store.get().cloned() else {
            return (devices, Allowed::all());
        };
        let found = tokio::task::spawn_blocking(move || -> crate::store::Result<_> {
            let (user, allowed) = match caller {
                Some((user, workspace)) => {
                    let scope = store.user(user);
                    let allowed = scope.workspace_by_id(workspace)?.allowed_selectors()?;
                    (scope, allowed)
                }
                None => {
                    let scope = store.user(store.ensure_owner()?.id);
                    let allowed = scope.workspace(DEFAULT_WORKSPACE)?.allowed_selectors()?;
                    (scope, allowed)
                }
            };
            Ok((user.devices()?, allowed))
        })
        .await;
        match found {
            Ok(Ok((browser, (names, tags)))) => {
                devices.extend(
                    browser
                        .into_iter()
                        .filter(|device| device.kind == DeviceKind::Browser)
                        .map(|device| Device {
                            name: device.name,
                            tags: device.tags,
                            // Listening: a connection is subscribed to its stream.
                            listening: self.streams.is_listening(device.id),
                            route: Route::Browser(device.id),
                        }),
                );
                (devices, Allowed::only(names, tags))
            }
            // The store failing must not widen access: show nothing extra
            // and allow only the server outputs' own names.
            _ => {
                let names = devices
                    .iter()
                    .map(|device| device.name.clone())
                    .collect::<Vec<_>>();
                (devices, Allowed::only(names, []))
            }
        }
    }
}

/// What `get_audio_capabilities` shows: the allowed devices only.
pub fn summaries(devices: &[Device], allowed: &Allowed) -> Vec<DeviceSummary> {
    devices
        .iter()
        .filter(|device| allowed.permits(device))
        .map(|device| DeviceSummary {
            name: device.name.clone(),
            tags: device.tags.clone(),
            listening: device.listening,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, tags: &[&str], listening: bool) -> Device {
        Device {
            name: name.into(),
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
    fn arguments_become_one_selector_defaulting_to_the_default_tag() {
        assert_eq!(
            Selector::from_arguments(None, None),
            Ok(Selector::Tag("default".into()))
        );
        assert_eq!(
            Selector::from_arguments(Some("phone".into()), None),
            Ok(Selector::Device("phone".into()))
        );
        assert_eq!(
            Selector::from_arguments(None, Some("kitchen".into())),
            Ok(Selector::Tag("kitchen".into()))
        );
        assert_eq!(
            Selector::from_arguments(Some("phone".into()), Some("kitchen".into())),
            Err(SelectorError::Both)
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
    fn the_default_tag_fails_like_any_tag_when_nobody_carries_it() {
        let devices = [device("desk", &["office"], true)];
        let default = Selector::from_arguments(None, None).unwrap();
        let error = resolve(&devices, &Allowed::all(), &default).unwrap_err();
        assert_eq!(error.code(), "nothing_listening");
        assert_eq!(error.to_string(), "no tag `default` is listening");
    }

    #[test]
    fn a_device_outside_the_workspace_looks_unknown() {
        let devices = [
            device("desk", &["office", "default"], true),
            device("kitchen-tablet", &["kitchen", "default"], true),
        ];
        let work = Allowed::only([], ["office".to_owned()]);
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
        // Tags only reach the allowed devices.
        assert_eq!(
            names(resolve(&devices, &work, &Selector::Tag("default".into()))),
            ["desk"]
        );
        // Capabilities list only what the workspace may use.
        let shown = summaries(&devices, &work);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "desk");

        let by_name = Allowed::only(["kitchen-tablet".to_owned()], []);
        assert_eq!(
            names(resolve(&devices, &by_name, &outside)),
            ["kitchen-tablet"]
        );
    }

    #[tokio::test]
    async fn the_directory_follows_browser_devices_and_workspace_limits() {
        let streams = DeviceStreams::default();
        let directory = DeviceDirectory::new(&OutputsConfig::default(), streams.clone());
        let (devices, _) = directory.snapshot(None).await;
        assert_eq!(devices.len(), 1, "stdio: the profile's outputs only");

        let store = Arc::new(Store::open_in_memory().unwrap());
        directory.attach_store(store.clone());
        let owner = store.ensure_owner().unwrap();
        let (phone, _) = store
            .user(owner.id)
            .add_browser_device("phone", &["default", "pocket"])
            .unwrap();
        let (devices, allowed) = directory.snapshot(None).await;
        let shown = summaries(&devices, &allowed);
        assert_eq!(
            shown
                .iter()
                .map(|device| device.name.as_str())
                .collect::<Vec<_>>(),
            ["this-computer", "phone"]
        );
        assert!(!shown[1].listening, "no connection yet");
        // A connection subscribing makes it listen; dropping it stops that.
        let connection = streams.subscribe(phone.id).unwrap();
        let (live, live_allowed) = directory.snapshot(None).await;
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
        // The default tag still reaches the listening server output.
        assert_eq!(
            names(resolve(
                &devices,
                &allowed,
                &Selector::Tag("default".into())
            )),
            ["this-computer"]
        );

        store.user(owner.id).remove_device(&phone.name).unwrap();
        let (devices, allowed) = directory.snapshot(None).await;
        assert_eq!(summaries(&devices, &allowed).len(), 1);
    }

    #[test]
    fn selectors_in_messages_are_one_short_line() {
        let long = format!("evil\n{}", "x".repeat(100));
        let shown = Selector::Device(long).to_string();
        assert!(!shown.contains('\n'));
        assert!(shown.chars().count() < 80);
    }
}
