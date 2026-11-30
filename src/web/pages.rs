//! The signed-in web UI (design.md §8): Home, History, Devices, Agents and
//! Settings. Pages are rendered on the server; htmx swaps live fragments
//! when the activity feed (`GET /events`, Server-Sent Events) says
//! something changed.

use std::{collections::HashMap, convert::Infallible, net::SocketAddr, sync::Arc, time::Duration};

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures::Stream;
use serde::Deserialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{
    Client,
    auth::{AuthState, page},
};
use crate::{
    activity::{ActivityItem, ActivityKind, AgentRef},
    devices::ServerOutput,
    mcp::AgentSpeakServer,
    net::IpNet,
    playback::{
        PlaybackState,
        stream::{DeviceStreams, PageState},
    },
    store::{
        AuditEntry, DEFAULT_WORKSPACE, DeviceKind, SYSTEM_DEFAULT_HARDWARE_ID,
        ServerOutputSettings, Store, StoreError, UserId,
    },
};

/// Facts for Settings › Network: what the server listens on.
#[derive(Clone, Debug, Default)]
pub struct NetworkFacts {
    pub http: Vec<SocketAddr>,
    pub udp: Option<SocketAddr>,
    pub tcp: Option<SocketAddr>,
    pub trusted_proxies: Vec<IpNet>,
}

#[derive(Clone)]
pub struct AppSetup {
    pub server: AgentSpeakServer,
    pub streams: DeviceStreams,
    pub network: NetworkFacts,
}

#[derive(Clone)]
struct AppState {
    auth: AuthState,
    store: Arc<Store>,
    setup: Arc<AppSetup>,
}

pub fn routes(auth: AuthState, setup: AppSetup) -> Router {
    let state = AppState {
        store: auth.store.clone(),
        auth,
        setup: Arc::new(setup),
    };
    Router::new()
        .route("/", get(home))
        .route("/history", get(history))
        .route("/devices", get(devices))
        .route("/agents", get(agents).post(connect_agent))
        .route("/agents/{name}/remove", post(remove_agent))
        .route("/settings", get(settings).post(save_settings))
        .route("/events", get(events))
        .route("/fragments/now", get(now_fragment))
        .route("/fragments/devices", get(devices_fragment))
        .route("/fragments/stop", get(stop_fragment))
        .route("/stop", post(stop))
        .route("/test", post(test_sentence))
        .route("/items/{id}/skip", post(skip))
        .route("/outputs/{key}", post(save_output))
        .route("/static/htmx.js", get(htmx_js))
        .route("/static/htmx-sse.js", get(htmx_sse_js))
        .route("/static/app.js", get(app_js))
        .with_state(state)
}

fn script(source: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        source,
    )
        .into_response()
}

async fn htmx_js() -> Response {
    script(include_str!("../../static/vendor/htmx.min.js"))
}

async fn app_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../../static/app.js"),
    )
        .into_response()
}

async fn htmx_sse_js() -> Response {
    script(include_str!("../../static/vendor/htmx-sse.min.js"))
}

/// The signed-in user, or the response that sends them to sign in.
macro_rules! signed_in {
    ($state:expr, $client:expr, $headers:expr, $path:expr) => {
        match $state
            .auth
            .require_session(&$headers, $client.https, $path)
            .await
        {
            Ok(session) => session,
            Err(response) => return response,
        }
    };
}

/// Run store work off the async threads.
// A handler returns the response as is; boxing it would gain nothing.
#[allow(clippy::result_large_err)]
async fn blocking<T: Send + 'static>(
    store: &Arc<Store>,
    work: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, Response> {
    let store = store.clone();
    match tokio::task::spawn_blocking(move || work(&store)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error @ StoreError::NotFound(_))) => {
            Err((StatusCode::NOT_FOUND, format!("{error}\n")).into_response())
        }
        Ok(Err(error @ (StoreError::AlreadyExists(_) | StoreError::InvalidName(_)))) => {
            Err((StatusCode::UNPROCESSABLE_ENTITY, format!("{error}\n")).into_response())
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "web UI store error");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "something went wrong\n").into_response())
        }
        Err(_) => {
            Err((StatusCode::INTERNAL_SERVER_ERROR, "something went wrong\n").into_response())
        }
    }
}

/// htmx requests get 204 (the feed refreshes the page); plain form posts
/// go back to where they came from.
fn done(headers: &HeaderMap, fallback: &str) -> Response {
    if headers.contains_key("hx-request") {
        StatusCode::NO_CONTENT.into_response()
    } else {
        Redirect::to(fallback).into_response()
    }
}

// ---- Shared view models ---------------------------------------------------

/// The five device states (design.md §8), shown as a dot plus the word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Playing,
    Ready,
    NeedsTap,
    Offline,
    Off,
}

impl Status {
    pub fn word(self) -> &'static str {
        match self {
            Self::Playing => "Playing",
            Self::Ready => "Ready",
            Self::NeedsTap => "Needs a tap",
            Self::Offline => "Offline",
            Self::Off => "Off",
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Ready => "ready",
            Self::NeedsTap => "attention",
            Self::Offline => "offline",
            Self::Off => "off",
        }
    }
}

pub struct DeviceRow {
    pub name: String,
    pub kind: &'static str,
    pub status: Status,
    pub tags: Vec<String>,
    /// Server outputs: the settings key (hardware ID); browsers: empty.
    pub key: String,
    pub os_name: String,
    pub enabled: bool,
    pub hidden: bool,
    pub connected: bool,
    pub output: String,
}

pub struct ItemRow {
    pub id: String,
    pub agent: String,
    pub what: String,
    pub text: Option<String>,
    pub devices: String,
    pub state: &'static str,
    pub state_class: &'static str,
    pub when: String,
    pub error: Option<String>,
    pub playing: bool,
}

fn ago(at: i64) -> String {
    let seconds = (OffsetDateTime::now_utc().unix_timestamp() - at).max(0);
    match seconds {
        0..=9 => "just now".into(),
        10..=59 => format!("{seconds} s ago"),
        60..=3_599 => format!("{} min ago", seconds / 60),
        3_600..=86_399 => format!("{} h ago", seconds / 3_600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

fn agent_label(agent: &AgentRef, tokens: &HashMap<i64, String>) -> String {
    match agent {
        AgentRef::Token(id) => tokens
            .get(id)
            .cloned()
            .unwrap_or_else(|| "Removed agent".into()),
        AgentRef::Client(Some(name)) => format!("{name} (no key)"),
        AgentRef::Client(None) => "Agent (no key)".into(),
    }
}

fn item_row(item: &ActivityItem, tokens: &HashMap<i64, String>) -> ItemRow {
    let (state, state_class) = match item.state {
        PlaybackState::Accepted => ("Waiting", "offline"),
        PlaybackState::Playing => ("Playing", "playing"),
        PlaybackState::Completed => ("Played", "ready"),
        PlaybackState::Interrupted => ("Stopped", "off"),
        PlaybackState::Failed => ("Didn't play", "attention"),
    };
    let what = match item.kind {
        ActivityKind::Speech => "Speech",
        ActivityKind::Cue => "Sound",
        ActivityKind::Audio => "Audio file",
    };
    ItemRow {
        id: item.id.to_string(),
        agent: agent_label(&item.agent, tokens),
        what: what.into(),
        text: item.text.clone(),
        devices: item.devices.join(", "),
        state,
        state_class,
        when: ago(item.created_at),
        error: item.error.clone(),
        playing: item.state == PlaybackState::Playing,
    }
}

impl AppState {
    async fn token_names(&self, user: UserId) -> HashMap<i64, String> {
        blocking(&self.store, move |store| {
            store.user(user).workspace(DEFAULT_WORKSPACE)?.tokens()
        })
        .await
        .map(|tokens| {
            tokens
                .into_iter()
                .map(|token| (token.id, token.name))
                .collect()
        })
        .unwrap_or_default()
    }

    /// Every device, server outputs first, with its status now.
    async fn device_rows(&self, user: UserId) -> Vec<DeviceRow> {
        let live = self.setup.server.activity().live(None);
        let playing = |name: &str| {
            live.iter().any(|item| {
                item.state == PlaybackState::Playing
                    && item.devices.iter().any(|device| device == name)
            })
        };
        let outputs = self.setup.server.devices().server_outputs(Some(user)).await;
        let mut rows: Vec<DeviceRow> = outputs
            .into_iter()
            .map(|output: ServerOutput| {
                let status = if !output.enabled {
                    Status::Off
                } else if !output.connected {
                    Status::Offline
                } else if playing(&output.name) {
                    Status::Playing
                } else {
                    Status::Ready
                };
                DeviceRow {
                    kind: if output.hardware_id.is_none() {
                        "default"
                    } else {
                        "speaker"
                    },
                    key: output.key().to_owned(),
                    os_name: output.os_name.clone().unwrap_or_default(),
                    name: output.name,
                    status,
                    tags: output.tags,
                    enabled: output.enabled,
                    hidden: output.hidden,
                    connected: output.connected,
                    output: String::new(),
                }
            })
            .collect();
        let browsers = blocking(&self.store, move |store| store.user(user).devices())
            .await
            .unwrap_or_default();
        let streams = &self.setup.streams;
        rows.extend(
            browsers
                .into_iter()
                .filter(|device| device.kind == DeviceKind::Browser)
                .map(|device| {
                    let report = streams.page_report(device.id);
                    let status = if !streams.is_connected(device.id) {
                        Status::Offline
                    } else {
                        match report.as_ref().map(|report| report.state) {
                            Some(PageState::NeedsTap) => Status::NeedsTap,
                            Some(PageState::Paused) => Status::Off,
                            _ if playing(&device.name) => Status::Playing,
                            _ => Status::Ready,
                        }
                    };
                    DeviceRow {
                        kind: "phone",
                        key: String::new(),
                        os_name: String::new(),
                        status,
                        tags: device.tags,
                        enabled: true,
                        hidden: false,
                        connected: status != Status::Offline,
                        output: report
                            .and_then(|report| report.output)
                            .unwrap_or_else(|| "System default".into()),
                        name: device.name,
                    }
                }),
        );
        rows
    }

    fn anything_playing(&self) -> bool {
        !self.setup.server.activity().live(None).is_empty()
    }
}

// ---- Layout pieces --------------------------------------------------------

#[derive(Template)]
#[template(path = "fragments/stop.html")]
struct StopButton {
    playing: bool,
}

#[derive(Template)]
#[template(path = "fragments/now.html")]
struct NowFragment {
    items: Vec<ItemRow>,
}

#[derive(Template)]
#[template(path = "fragments/device_lines.html")]
struct DeviceLines {
    rows: Vec<DeviceRow>,
}

// ---- Home -----------------------------------------------------------------

#[derive(Template)]
#[template(path = "home.html")]
struct HomePage {
    nav: &'static str,
    can_sign_out: bool,
    playing: bool,
    first_run: bool,
    now: NowFragment,
    devices: DeviceLines,
    recent: Vec<ItemRow>,
}

async fn home(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/");
    let user = session.user.id;
    let tokens = state.token_names(user).await;
    let rows = state.device_rows(user).await;
    let activity = state.setup.server.activity();
    let recent: Vec<ItemRow> = activity
        .recent(None, 5)
        .iter()
        .map(|item| item_row(item, &tokens))
        .collect();
    let has_browser = rows.iter().any(|row| row.kind == "phone");
    let first_run = !has_browser && tokens.is_empty() && recent.is_empty();
    page(
        StatusCode::OK,
        HomePage {
            nav: "home",
            can_sign_out: state.auth.needs_password().await,
            playing: state.anything_playing(),
            first_run,
            now: NowFragment {
                items: activity
                    .live(None)
                    .iter()
                    .map(|item| item_row(item, &tokens))
                    .collect(),
            },
            devices: DeviceLines {
                rows: rows.into_iter().filter(|row| !row.hidden).collect(),
            },
            recent,
        },
    )
}

async fn now_fragment(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/");
    let tokens = state.token_names(session.user.id).await;
    page(
        StatusCode::OK,
        NowFragment {
            items: state
                .setup
                .server
                .activity()
                .live(None)
                .iter()
                .map(|item| item_row(item, &tokens))
                .collect(),
        },
    )
}

async fn devices_fragment(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/");
    let rows = state.device_rows(session.user.id).await;
    page(
        StatusCode::OK,
        DeviceLines {
            rows: rows.into_iter().filter(|row| !row.hidden).collect(),
        },
    )
}

async fn stop_fragment(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/");
    page(
        StatusCode::OK,
        StopButton {
            playing: state.anything_playing(),
        },
    )
}

/// "Stop speaking": stop every device and clear every queue.
async fn stop(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/");
    if let Err(error) = state.setup.server.playback().emergency_stop().await {
        tracing::warn!(%error, "stop from the web UI failed");
    }
    done(&headers, "/")
}

async fn skip(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/");
    if let Err(error) = state.setup.server.playback().cancel(id).await {
        tracing::warn!(%error, "skip from the web UI failed");
    }
    done(&headers, "/")
}

/// Home's test sentence, to the `default` tag.
async fn test_sentence(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/");
    state
        .setup
        .server
        .speak_from_web("Hello from Agent Speak.")
        .await;
    done(&headers, "/")
}

/// The live feed: `activity` when items change (coalesced), `tick` every
/// few seconds for device states.
async fn events(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/");
    let mut changes = state.setup.server.activity().subscribe();
    let stream = async_stream(move |sender| async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                change = changes.recv() => {
                    if matches!(change, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                    // Coalesce bursts (accepted, playing, completed) into one.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    while changes.try_recv().is_ok() {}
                    if sender.send(Event::default().event("activity").data("")).await.is_err() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    if sender.send(Event::default().event("tick").data("")).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// A stream fed by a task, without another dependency.
fn async_stream<F, Fut>(produce: F) -> impl Stream<Item = Result<Event, Infallible>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<Event>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    tokio::spawn(produce(sender));
    futures::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|event| (Ok(event), receiver))
    })
}

// ---- History --------------------------------------------------------------

#[derive(Template)]
#[template(path = "history.html")]
struct HistoryPage {
    nav: &'static str,
    can_sign_out: bool,
    playing: bool,
    items: Vec<ItemRow>,
    only_failed: bool,
    keep_text: bool,
    retention_hours: i64,
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    show: String,
}

async fn history(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Query(query): Query<HistoryQuery>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/history");
    let tokens = state.token_names(session.user.id).await;
    let only_failed = query.show == "failed";
    let activity = state.setup.server.activity();
    let items = activity
        .recent(None, 500)
        .iter()
        .filter(|item| {
            !only_failed
                || matches!(
                    item.state,
                    PlaybackState::Failed | PlaybackState::Interrupted
                )
        })
        .map(|item| item_row(item, &tokens))
        .collect();
    page(
        StatusCode::OK,
        HistoryPage {
            nav: "history",
            can_sign_out: state.auth.needs_password().await,
            playing: state.anything_playing(),
            items,
            only_failed,
            keep_text: activity.keep_text(),
            retention_hours: activity.retention_seconds() / 3_600,
        },
    )
}

// ---- Devices --------------------------------------------------------------

#[derive(Template)]
#[template(path = "devices.html")]
struct DevicesPage {
    nav: &'static str,
    can_sign_out: bool,
    playing: bool,
    outputs: Vec<DeviceRow>,
    hidden: Vec<DeviceRow>,
    browsers: Vec<DeviceRow>,
    tags: Vec<(String, usize)>,
    filter: String,
}

#[derive(Deserialize)]
struct DevicesQuery {
    #[serde(default)]
    tag: String,
}

async fn devices(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Query(query): Query<DevicesQuery>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/devices");
    let rows = state.device_rows(session.user.id).await;
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in &rows {
        for tag in &row.tags {
            *counts.entry(tag.clone()).or_default() += 1;
        }
    }
    let mut tags: Vec<(String, usize)> = counts.into_iter().collect();
    tags.sort();
    let shown = |row: &DeviceRow| query.tag.is_empty() || row.tags.contains(&query.tag);
    let (mut outputs, mut hidden, mut browsers) = (Vec::new(), Vec::new(), Vec::new());
    for row in rows {
        if !shown(&row) {
            continue;
        }
        if row.kind == "phone" {
            browsers.push(row);
        } else if row.hidden {
            hidden.push(row);
        } else {
            outputs.push(row);
        }
    }
    page(
        StatusCode::OK,
        DevicesPage {
            nav: "devices",
            can_sign_out: state.auth.needs_password().await,
            playing: state.anything_playing(),
            outputs,
            hidden,
            browsers,
            tags,
            filter: query.tag,
        },
    )
}

#[derive(Deserialize)]
struct OutputForm {
    name: String,
    #[serde(default)]
    tags: String,
    /// Checkbox: present when on.
    enabled: Option<String>,
    #[serde(default)]
    hidden: Option<String>,
}

fn split_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = text
        .split(|character: char| character == ',' || character.is_whitespace())
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// Save a server output's settings: name, tags, on/off, hidden.
async fn save_output(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Form(form): Form<OutputForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/devices");
    let known = state
        .setup
        .server
        .devices()
        .server_outputs(Some(session.user.id))
        .await
        .into_iter()
        .any(|output| output.key() == key);
    if !known {
        return (StatusCode::NOT_FOUND, "no such output\n").into_response();
    }
    let settings = ServerOutputSettings {
        hardware_id: if key == SYSTEM_DEFAULT_HARDWARE_ID {
            SYSTEM_DEFAULT_HARDWARE_ID.to_owned()
        } else {
            key
        },
        name: form.name.trim().to_owned(),
        tags: split_tags(&form.tags),
        enabled: form.enabled.is_some(),
        hidden: form.hidden.is_some_and(|value| value == "1"),
    };
    let user = session.user.id;
    match blocking(&state.store, move |store| {
        store.user(user).save_server_output(&settings)
    })
    .await
    {
        Ok(()) => done(&headers, "/devices"),
        Err(response) => response,
    }
}

// ---- Agents ---------------------------------------------------------------

pub struct AgentRow {
    pub name: String,
    pub created: String,
    pub last_used: String,
    pub from: String,
}

#[derive(Template)]
#[template(path = "agents.html")]
struct AgentsPage {
    nav: &'static str,
    can_sign_out: bool,
    playing: bool,
    agents: Vec<AgentRow>,
    guests: bool,
    /// Shown once, right after connecting.
    connected: Option<Connected>,
    error: Option<String>,
}

pub struct Connected {
    pub name: String,
    pub tool: String,
    pub command: String,
}

async fn agents_page(
    state: &AppState,
    user: UserId,
    connected: Option<Connected>,
    error: Option<String>,
) -> Response {
    let listed = blocking(&state.store, move |store| {
        let tokens = store.user(user).workspace(DEFAULT_WORKSPACE)?.tokens()?;
        let guests = store.guest_workspace()?.is_some();
        Ok((tokens, guests))
    })
    .await;
    let (tokens, guests) = match listed {
        Ok(listed) => listed,
        Err(response) => return response,
    };
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    page(
        status,
        AgentsPage {
            nav: "agents",
            can_sign_out: state.auth.needs_password().await,
            playing: state.anything_playing(),
            agents: tokens
                .into_iter()
                .map(|token| AgentRow {
                    name: token.name,
                    created: ago(token.created_at),
                    last_used: token.last_used_at.map_or_else(|| "Never".into(), ago),
                    from: token.last_used_from.unwrap_or_default(),
                })
                .collect(),
            guests,
            connected,
            error,
        },
    )
}

async fn agents(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    agents_page(&state, session.user.id, None, None).await
}

#[derive(Deserialize)]
struct ConnectForm {
    name: String,
    tool: String,
}

/// The one command (or snippet) that connects an agent, with its key.
fn connect_command(tool: &str, url: &str, key: &str) -> String {
    match tool {
        "claude-code" => format!(
            "claude mcp add --transport http agent-speak {url} --header \"Authorization: Bearer {key}\""
        ),
        "codex" => format!(
            "# ~/.codex/config.toml\n[mcp_servers.agent-speak]\nurl = \"{url}\"\nhttp_headers = {{ Authorization = \"Bearer {key}\" }}"
        ),
        _ => format!("URL: {url}\nHeader: Authorization: Bearer {key}"),
    }
}

async fn connect_agent(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<ConnectForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    let user = session.user.id;
    let name = form.name.trim().to_owned();
    let actor = session.user.name.clone();
    let created = blocking(&state.store, {
        let name = name.clone();
        move |store| {
            store
                .user(user)
                .workspace(DEFAULT_WORKSPACE)?
                .create_token(&name, &actor)
        }
    })
    .await;
    let secret = match created {
        Ok(secret) => secret,
        Err(_) => {
            let message = if crate::config::valid_entry_id(&name) {
                format!("An agent named `{name}` already exists.")
            } else {
                format!(
                    "`{name}` isn't a valid name: use letters, digits, `.`, `_` or `-`, starting with a letter or digit."
                )
            };
            return agents_page(&state, user, None, Some(message)).await;
        }
    };
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let scheme = if client.https { "https" } else { "http" };
    let url = format!("{scheme}://{host}/mcp");
    let (tool, label) = match form.tool.as_str() {
        "claude-code" => ("claude-code", "Claude Code"),
        "codex" => ("codex", "Codex"),
        _ => ("other", "another agent"),
    };
    let connected = Connected {
        name,
        tool: label.into(),
        command: connect_command(tool, &url, secret.expose()),
    };
    let mut response = agents_page(&state, user, Some(connected), None).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn remove_agent(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    let user = session.user.id;
    let actor = session.user.name.clone();
    match blocking(&state.store, move |store| {
        store
            .user(user)
            .workspace(DEFAULT_WORKSPACE)?
            .revoke_token(&name, &actor)
    })
    .await
    {
        Ok(()) => done(&headers, "/agents"),
        Err(response) => response,
    }
}

// ---- Settings -------------------------------------------------------------

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    nav: &'static str,
    can_sign_out: bool,
    playing: bool,
    http: Vec<String>,
    udp: String,
    tcp: String,
    proxies: Vec<String>,
    voice: String,
    guests: bool,
    allowed: String,
    keep_text: bool,
    retention_hours: i64,
    log: Vec<AuditRow>,
}

pub struct AuditRow {
    pub when: String,
    pub actor: String,
    pub action: String,
    pub target: String,
}

async fn settings(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let user = session.user.id;
    let loaded = blocking(&state.store, move |store| {
        let guests = store.guest_workspace()?.is_some();
        let (names, tags) = store
            .user(user)
            .workspace(DEFAULT_WORKSPACE)?
            .allowed_selectors()?;
        let log: Vec<AuditEntry> = store.audit_entries(50)?;
        Ok((guests, names, tags, log))
    })
    .await;
    let (guests, names, tags, log) = match loaded {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    let network = &state.setup.network;
    let activity = state.setup.server.activity();
    let allowed = if names.is_empty() && tags.is_empty() {
        "Every device".to_owned()
    } else {
        names
            .iter()
            .map(|name| format!("device {name}"))
            .chain(tags.iter().map(|tag| format!("tag {tag}")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    page(
        StatusCode::OK,
        SettingsPage {
            nav: "settings",
            can_sign_out: state.auth.needs_password().await,
            playing: state.anything_playing(),
            http: network
                .http
                .iter()
                .map(|address| format!("http://{address}/ (HTTP)"))
                .collect(),
            udp: network
                .udp
                .map_or_else(|| "Not listening".into(), |address| address.to_string()),
            tcp: network
                .tcp
                .map_or_else(|| "Not listening".into(), |address| address.to_string()),
            proxies: network
                .trusted_proxies
                .iter()
                .map(ToString::to_string)
                .collect(),
            voice: state.setup.server.voice_summary(),
            guests,
            allowed,
            keep_text: activity.keep_text(),
            retention_hours: activity.retention_seconds() / 3_600,
            log: log
                .into_iter()
                .map(|entry| AuditRow {
                    when: ago(entry.at),
                    actor: entry.actor,
                    action: entry.action,
                    target: entry.detail,
                })
                .collect(),
        },
    )
}

#[derive(Deserialize)]
struct SettingsForm {
    keep_text: Option<String>,
    retention_hours: i64,
    guests: Option<String>,
}

async fn save_settings(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<SettingsForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let activity = state.setup.server.activity();
    activity.set_keep_text(form.keep_text.is_some());
    activity.set_retention_seconds(form.retention_hours.clamp(1, 24 * 30) * 3_600);
    let guests = form.guests.is_some();
    let actor = session.user.name.clone();
    let user = session.user.id;
    match blocking(&state.store, move |store| {
        store
            .user(user)
            .workspace(DEFAULT_WORKSPACE)?
            .set_guest_agents(guests, &actor)
    })
    .await
    {
        Ok(()) => done(&headers, "/settings"),
        Err(response) => response,
    }
}
