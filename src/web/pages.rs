//! The signed-in web UI: Home
//! (first run and everyday), History, Devices, Agents and Settings. Pages
//! are rendered on the server; htmx swaps the live parts of Home when the
//! activity feed (`GET /events`, Server-Sent Events) says something changed.
//! Changes are plain form posts that come back to the same page.

use std::{
    collections::{BTreeMap, HashMap},
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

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
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{
    Client,
    auth::{AuthState, page},
    scope::Scope,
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
    store::{AuditEntry, Device, DeviceKind, ServerOutputSettings, Store, StoreError, UserId},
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
    /// Ends the live feeds, so a graceful shutdown doesn't wait on them.
    pub shutdown: tokio_util::sync::CancellationToken,
    pub server: AgentSpeakServer,
    pub streams: DeviceStreams,
    pub network: NetworkFacts,
    /// Where Settings changes are saved.
    pub settings: Arc<crate::web::settings::SettingsFile>,
    pub data_dir: std::path::PathBuf,
    /// Uploaded sounds.
    pub audio_dir: std::path::PathBuf,
}

#[derive(Clone)]
struct AppState {
    auth: AuthState,
    store: Arc<Store>,
    setup: Arc<AppSetup>,
    started: OffsetDateTime,
    /// Engine installs in progress, or ended with an error, by slug.
    engine_jobs: Arc<std::sync::Mutex<HashMap<String, EngineJob>>>,
}

/// The app, for the listening page: signed in, it shows inside the app's
/// shell, so moving between it and the other pages keeps the sound playing.
#[derive(Clone)]
pub struct InApp(AppState);

#[derive(Template)]
#[template(path = "listen_app.html")]
struct ListenInApp {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    device: crate::web::listen::DeviceView,
    can_manage: bool,
    /// Where the gear goes: the app page this view was opened from.
    back: String,
}

impl InApp {
    /// The listening page for `user`'s browser `device`, in the shell of
    /// the default workspace (the device's cookie reaches only `/listen`).
    pub async fn listen(
        &self,
        user: UserId,
        device: crate::web::listen::DeviceView,
        headers: &HeaderMap,
    ) -> Response {
        let state = &self.0;
        let (shell, _) = match state.shell(user, None).await {
            Ok(found) => found,
            Err(response) => return response,
        };
        page(
            StatusCode::OK,
            ListenInApp {
                nav: "listen",
                can_sign_out: state.can_sign_out().await,
                live: state.live_count(),
                shell,
                device,
                can_manage: true,
                back: opened_from(headers),
            },
        )
    }
}

/// The app page a request came from, by htmx's `HX-Current-URL`: the
/// listening view's way back. Activity when it came from elsewhere.
fn opened_from(headers: &HeaderMap) -> String {
    let path = headers
        .get("hx-current-url")
        .and_then(|value| value.to_str().ok())
        .and_then(|url| url.split_once("://"))
        .and_then(|(_, rest)| rest.find('/').map(|at| rest[at..].to_owned()));
    match path {
        Some(path)
            if !path.starts_with("//")
                && !path.starts_with("/listen")
                && path.split(['?', '#']).next() != Some("/") =>
        {
            path
        }
        _ => "/activity".into(),
    }
}

pub fn routes(auth: AuthState, setup: AppSetup) -> (Router, InApp) {
    let state = AppState {
        store: auth.store.clone(),
        auth,
        setup: Arc::new(setup),
        started: OffsetDateTime::now_utc(),
        engine_jobs: Arc::default(),
    };
    let in_app = InApp(state.clone());
    let app = Router::new()
        .route("/", get(landing))
        .route("/activity", get(activity))
        .route("/history", get(history))
        .route("/devices", get(devices))
        .route("/outputs/{key}", post(change_output))
        .route("/browsers/{id}", post(change_browser))
        .route("/devices/groups", post(set_group))
        .route("/agents", get(agents).post(connect_agent))
        .route("/agents/guests", post(set_guests))
        .route("/agents/{name}/remove", post(remove_agent))
        .route("/agents/{name}/rename", post(rename_agent))
        .route("/workspaces", get(workspaces).post(create_workspace))
        .route("/sounds", get(sounds).post(create_board))
        // Uploads are checked against Settings › Server; this is a ceiling.
        .route(
            "/sounds/{board}/upload",
            post(upload_sound).layer(axum::extract::DefaultBodyLimit::max(101 * 1024 * 1024)),
        )
        .route("/sounds/{board}/{action}", post(change_board))
        .route("/sounds/{board}/items/{item}/audio", get(item_audio))
        .route("/sounds/{board}/items/{item}/{action}", post(change_item))
        .route("/workspaces/{slug}/test", post(workspace_test))
        .route("/workspaces/{slug}/policy", post(workspace_policy))
        .route("/workspaces/{slug}/{action}", post(change_workspace))
        .route("/settings", get(settings))
        .route(
            "/settings/engines/openai-http/endpoint",
            post(change_endpoint),
        )
        .route("/settings/engines/pocket-tts/setup", post(pocket_setup))
        .route("/settings/account/password", post(change_password))
        .route("/settings/server", post(save_server_settings))
        .route("/settings/account/sign-ins/{id}/end", post(end_sign_in))
        .route(
            "/settings/engines/pocket-tts/voices/{voice}/remove",
            post(pocket_remove_voice),
        )
        .route("/settings/engines/{slug}/{action}", post(change_engine))
        .route("/fragments/engines", get(engines_fragment))
        .route("/events", get(events))
        .route("/setup/skip", post(skip_setup))
        .route("/fragments/activity", get(activity_fragment))
        .route("/fragments/stop", get(stop_fragment))
        .route("/stop", post(stop))
        .route("/test", post(test_sentence))
        .route("/static/vendor/webawesome/{*path}", get(webawesome))
        .route("/static/htmx.js", get(htmx_js))
        .route("/static/htmx-sse.js", get(htmx_sse_js))
        .route("/static/app.js", get(app_js))
        .route("/static/player.js", get(player_js))
        .route("/static/fonts/{file}", get(font))
        .with_state(state);
    (super::scope::scoped(app), in_app)
}

// ---- The shell: header and current workspace -------------------------------

/// What every page's header needs: the workspace shown and the others to
/// switch to.
pub struct Shell {
    /// `""` for the default workspace, else `/w/<id>`: the prefix of this
    /// workspace's pages.
    pub base: String,
    /// The current workspace's display name and ID.
    pub name: String,
    pub slug: String,
    pub is_default: bool,
    pub menu: Vec<MenuEntry>,
    /// IDs a new workspace can't take, space-separated, so the page can
    /// show the ID a name will get.
    pub taken_slugs: String,
    /// The New workspace pop-up opens with the page (after a refusal).
    pub creating: bool,
    pub new_error: Option<String>,
}

pub struct MenuEntry {
    pub name: String,
    pub href: String,
    pub current: bool,
    pub is_default: bool,
}

impl Shell {
    /// Where a change to this workspace posts (`"device"`, `"agent"`…).
    pub fn action(&self, change: &str) -> String {
        format!("/workspaces/{}/{change}", self.slug)
    }

    /// This workspace's address for `page` (`"devices"`, or `""` for
    /// Activity).
    pub fn href(&self, page: &str) -> String {
        match (self.base.is_empty(), page.is_empty()) {
            (true, true) => "/activity".into(),
            (true, false) => format!("/{page}"),
            (false, true) => format!("{}/activity", self.base),
            (false, false) => format!("{}/{page}", self.base),
        }
    }
}

/// The workspace's page prefix: none for the default.
fn base_of(workspace: &crate::store::Workspace) -> String {
    if workspace.is_default {
        String::new()
    } else {
        format!("/w/{}", workspace.slug)
    }
}

impl AppState {
    /// The header for `user`, and the workspace the address names (the
    /// default on plain paths).
    /// Save the settings of `user`'s outputs that have none yet, so each
    /// has a row to put in or take out of a workspace (an output without
    /// one counts as in the default).
    #[allow(clippy::result_large_err)] // as for `blocking`
    async fn save_unsaved_outputs(&self, user: UserId) -> Result<(), Response> {
        let unsaved: Vec<ServerOutputSettings> = self
            .setup
            .server
            .devices()
            .server_outputs(Some(user))
            .await
            .into_iter()
            .filter(|output| !output.saved)
            .map(|output| ServerOutputSettings {
                hardware_id: output.hardware_id,
                name: output.name,
                label: output.label,
                tags: output.tags,
                enabled: output.enabled,
                hidden: output.hidden,
            })
            .collect();
        if unsaved.is_empty() {
            return Ok(());
        }
        blocking(&self.store, move |store| {
            let scope = store.user(user);
            for settings in &unsaved {
                scope.save_server_output(settings)?;
            }
            Ok(())
        })
        .await
    }

    #[allow(clippy::result_large_err)] // as for `blocking`
    async fn shell(
        &self,
        user: UserId,
        scope: Option<&Scope>,
    ) -> Result<(Shell, crate::store::Workspace), Response> {
        let wanted = scope.map(|scope| scope.0.clone());
        let (workspaces, taken) = blocking(&self.store, move |store| {
            Ok((store.user(user).workspaces()?, store.unavailable_slugs()?))
        })
        .await?;
        let current = workspaces
            .iter()
            .find(|workspace| match &wanted {
                Some(slug) => workspace.slug == *slug,
                None => workspace.is_default,
            })
            .cloned()
            .ok_or_else(|| (StatusCode::NOT_FOUND, "no such workspace\n").into_response())?;
        let shell = Shell {
            base: base_of(&current),
            name: current.name.clone(),
            slug: current.slug.clone(),
            is_default: current.is_default,
            menu: workspaces
                .iter()
                .map(|workspace| MenuEntry {
                    name: workspace.name.clone(),
                    href: match base_of(workspace) {
                        base if base.is_empty() => "/".into(),
                        base => base,
                    },
                    current: workspace.id == current.id,
                    is_default: workspace.is_default,
                })
                .collect(),
            taken_slugs: taken.join(" "),
            creating: false,
            new_error: None,
        };
        Ok((shell, current))
    }
}

// ---- Static files ---------------------------------------------------------

fn script(source: &'static str, cache: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, cache),
        ],
        source,
    )
        .into_response()
}

mod webawesome_files {
    include!(concat!(env!("OUT_DIR"), "/webawesome.rs"));
}

/// Web Awesome's modules and theme, vendored (static/vendor/README).
async fn webawesome(Path(path): Path<String>) -> Response {
    let Some((_, body)) = webawesome_files::FILES
        .iter()
        .find(|(name, _)| *name == path)
    else {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    };
    let kind = if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else {
        "text/javascript; charset=utf-8"
    };
    // The entry module names the components in use, which change with
    // the server; the components themselves may be kept a day.
    let cache = if path == "webawesome.js" {
        "no-cache"
    } else {
        "public, max-age=86400"
    };
    (
        [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, cache)],
        *body,
    )
        .into_response()
}

async fn htmx_js() -> Response {
    script(
        include_str!("../../static/vendor/htmx.min.js"),
        "public, max-age=86400",
    )
}

async fn htmx_sse_js() -> Response {
    script(
        include_str!("../../static/vendor/htmx-sse.min.js"),
        "public, max-age=86400",
    )
}

async fn app_js() -> Response {
    script(include_str!("../../static/app.js"), "no-cache")
}

async fn player_js() -> Response {
    script(include_str!("../../static/player.js"), "no-cache")
}

/// Inter, Space Grotesk and JetBrains Mono (SIL Open Font License 1.1),
/// Latin subsets; other scripts fall back to the system's fonts.
async fn font(Path(file): Path<String>) -> Response {
    let bytes: &'static [u8] = match file.as_str() {
        "inter.woff2" => include_bytes!("../../static/fonts/inter.woff2"),
        "space-grotesk.woff2" => include_bytes!("../../static/fonts/space-grotesk.woff2"),
        "jetbrains-mono.woff2" => include_bytes!("../../static/fonts/jetbrains-mono.woff2"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        bytes,
    )
        .into_response()
}

// ---- Helpers --------------------------------------------------------------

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
        Ok(Err(
            error @ (StoreError::AlreadyExists(_)
            | StoreError::InvalidName(_)
            | StoreError::InvalidLabel
            | StoreError::InvalidSlug(_)
            | StoreError::Refused(_)),
        )) => Err((StatusCode::UNPROCESSABLE_ENTITY, format!("{error}\n")).into_response()),
        Ok(Err(error)) => {
            tracing::warn!(%error, "web UI store error");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "something went wrong\n").into_response())
        }
        Err(_) => {
            Err((StatusCode::INTERNAL_SERVER_ERROR, "something went wrong\n").into_response())
        }
    }
}

/// htmx requests (stop, test) get 204: the feed refreshes the page.
/// Plain form posts go back to where they came from.
fn done(headers: &HeaderMap, fallback: &str) -> Response {
    if headers.contains_key("hx-request") {
        StatusCode::NO_CONTENT.into_response()
    } else {
        Redirect::to(fallback).into_response()
    }
}

fn back(location: &str) -> Response {
    Redirect::to(location).into_response()
}

fn encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// An anchor-safe ID for a device card.
fn anchor(prefix: &str, key: &str) -> String {
    let safe: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("{prefix}-{safe}")
}

/// A Lucide icon (ISC), inline and decorative.
pub fn icon(name: &str, size: u32) -> String {
    let body = match name {
        "logo" => {
            // static/icon.svg's bubble and bars, scaled from its 256 grid.
            r#"<g transform="translate(-3.94 -4.81) scale(.125)" stroke-width="16"><path d="M100.5 57H154.5A56 56 0 0 1 210.5 113V134.5A56 56 0 0 1 154.5 190.5H106L67.5 212V186C67.5 172 44.5 162 44.5 134.5V113A56 56 0 0 1 100.5 57Z"/><path d="M98 114V139M157.5 114V139M128 93V158"/></g>"#
        }
        "stop" => r#"<rect x="6" y="6" width="12" height="12" rx="1.5"/>"#,
        // The listening page (Listen* boards).
        "volume" => {
            r#"<path d="M11 5 6 9H2v6h4l5 4V5z"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M19 5a10 10 0 0 1 0 14"/>"#
        }
        "pause" => {
            r#"<rect x="6" y="5" width="4" height="14" rx="1"/><rect x="14" y="5" width="4" height="14" rx="1"/>"#
        }
        "play" => {
            r#"<path d="M8 5.5v13a1 1 0 0 0 1.5.86l10.5-6.5a1 1 0 0 0 0-1.72L9.5 4.64A1 1 0 0 0 8 5.5z"/>"#
        }
        "signal" => {
            r#"<path d="M2 20h.01"/><path d="M7 20v-4"/><path d="M12 20v-8"/><path d="M17 20V8"/>"#
        }
        "settings" => {
            r#"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>"#
        }
        "chevron-down" => r#"<path d="m6 9 6 6 6-6"/>"#,
        "chevron-right" => r#"<path d="m9 18 6-6-6-6"/>"#,
        "chevron-left" => r#"<path d="m15 18-6-6 6-6"/>"#,
        "chevron-up" => r#"<path d="m18 15-6-6-6 6"/>"#,
        "smartphone" => {
            r#"<rect width="14" height="20" x="5" y="2" rx="2" ry="2"/><path d="M12 18h.01"/>"#
        }
        "tablet" => {
            r#"<rect width="16" height="20" x="4" y="2" rx="2" ry="2"/><line x1="12" x2="12.01" y1="18" y2="18"/>"#
        }
        "laptop" => {
            r#"<path d="M20 16V7a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v9m16 0H4m16 0 1.28 2.55a1 1 0 0 1-.9 1.45H3.62a1 1 0 0 1-.9-1.45L4 16"/>"#
        }
        "monitor" => {
            r#"<rect width="20" height="14" x="2" y="3" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/>"#
        }
        "speaker" => {
            r#"<rect width="16" height="20" x="4" y="2" rx="2"/><path d="M12 6h.01"/><circle cx="12" cy="14" r="4"/><path d="M12 14h.01"/>"#
        }
        "headphones" => {
            r#"<path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/>"#
        }
        // The language menu (Lucide "languages").
        "languages" => {
            r#"<path d="m5 8 6 6"/><path d="m4 14 6-6 2-3"/><path d="M2 5h12"/><path d="M7 2h1"/><path d="m22 22-5-10-5 10"/><path d="M14 18h6"/>"#
        }
        "plus" => r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#,
        "message" => r#"<path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z"/>"#,
        "sliders" => {
            r#"<path d="M20 7h-9"/><path d="M14 17H5"/><circle cx="17" cy="17" r="3"/><circle cx="7" cy="7" r="3"/>"#
        }
        "grip" => {
            r#"<circle cx="9" cy="5" r="1"/><circle cx="9" cy="12" r="1"/><circle cx="9" cy="19" r="1"/><circle cx="15" cy="5" r="1"/><circle cx="15" cy="12" r="1"/><circle cx="15" cy="19" r="1"/>"#
        }
        "grid" => {
            r#"<rect width="7" height="7" x="3" y="3" rx="1"/><rect width="7" height="7" x="14" y="3" rx="1"/><rect width="7" height="7" x="14" y="14" rx="1"/><rect width="7" height="7" x="3" y="14" rx="1"/>"#
        }
        "audio-lines" => {
            r#"<path d="M2 10v3"/><path d="M6 6v11"/><path d="M10 3v18"/><path d="M14 8v7"/><path d="M18 5v13"/><path d="M22 10v3"/>"#
        }
        "upload" => {
            r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" x2="12" y1="3" y2="15"/>"#
        }
        "folder-up" => {
            r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/><path d="M12 10v6"/><path d="m9 13 3-3 3 3"/>"#
        }
        "server" => {
            r#"<rect width="20" height="8" x="2" y="2" rx="2" ry="2"/><rect width="20" height="8" x="2" y="14" rx="2" ry="2"/><line x1="6" x2="6.01" y1="6" y2="6"/><line x1="6" x2="6.01" y1="18" y2="18"/>"#
        }
        "user" => r#"<circle cx="12" cy="8" r="5"/><path d="M20 21a8 8 0 0 0-16 0"/>"#,
        "lock" => {
            r#"<rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#
        }
        "qr" => {
            r#"<rect width="5" height="5" x="3" y="3" rx="1"/><rect width="5" height="5" x="16" y="3" rx="1"/><rect width="5" height="5" x="3" y="16" rx="1"/><path d="M21 16h-3a2 2 0 0 0-2 2v3"/><path d="M21 21v.01"/><path d="M12 7v3a2 2 0 0 1-2 2H7"/><path d="M3 12h.01"/><path d="M12 3h.01"/><path d="M12 16v.01"/><path d="M16 12h1"/><path d="M21 12v.01"/><path d="M12 21v-1"/>"#
        }
        "pencil" => {
            r#"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>"#
        }
        "eye" => {
            r#"<path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/>"#
        }
        "eye-off" => {
            r#"<path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49"/><path d="M14.084 14.158a3 3 0 0 1-4.242-4.242"/><path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143"/><path d="m2 2 20 20"/>"#
        }
        "trash" => {
            r#"<path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2"/><line x1="10" x2="10" y1="11" y2="17"/><line x1="14" x2="14" y1="11" y2="17"/>"#
        }
        "x" => r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#,
        "copy" => {
            r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
        }
        "check" => r#"<path d="M20 6 9 17l-5-5"/>"#,
        "package" => {
            r#"<path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z"/><path d="M12 22V12"/><path d="m3.3 7 7.703 4.734a2 2 0 0 0 2.004 0L20.7 7"/><path d="m7.5 4.27 9 5.15"/>"#
        }
        "security" => {
            r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/>"#
        }
        "voice" => {
            r#"<path d="M2 13a2 2 0 0 0 2-2V7a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0V4a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0v-4a2 2 0 0 1 2-2"/>"#
        }
        "devices" => {
            r#"<path d="M18 8V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h8"/><path d="M10 19v-3.96 3.15"/><path d="M7 19h5"/><rect width="6" height="10" x="16" y="12" rx="2"/>"#
        }
        "clock" => r#"<circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/>"#,
        "activity" => {
            r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>"#
        }
        "sun" => {
            r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/>"#
        }
        "moon" => r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>"#,
        "sun-moon" => {
            r#"<path d="M12 8a2.83 2.83 0 0 0 4 4 4 4 0 1 1-4-4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.9 4.9 1.4 1.4"/><path d="m17.7 17.7 1.4 1.4"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.3 17.7-1.4 1.4"/><path d="m19.1 4.9-1.4 1.4"/>"#
        }
        "log-out" => {
            r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" x2="9" y1="12" y2="12"/>"#
        }
        "info" => r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>"#,
        "key" => {
            r#"<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z"/><circle cx="16.5" cy="7.5" r=".5"/>"#
        }
        _ => "",
    };
    let stroke = if name == "stop" { "2.6" } else { "2" };
    // Icons that point a way are mirrored on right-to-left pages.
    let class = if matches!(name, "chevron-left" | "chevron-right" | "log-out") {
        "icon flip"
    } else {
        "icon"
    };
    format!(
        r#"<svg class="{class}" width="{size}" height="{size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{body}</svg>"#
    )
}

/// A time the browser shows in its own zone (`app.js`): "10:42" (clock),
/// "Today 10:42" (day-time) or "12 Nov" (date). The UTC clock time is the
/// fallback without script.
pub fn time_tag(at: &i64, format: &str) -> String {
    let moment = OffsetDateTime::from_unix_timestamp(*at).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let iso = moment.format(&Rfc3339).unwrap_or_default();
    let fallback = format!("{:02}:{:02}", moment.hour(), moment.minute());
    format!(r#"<time datetime="{iso}" data-format="{format}">{fallback}</time>"#)
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn ago(at: i64) -> String {
    let seconds = (now() - at).max(0);
    match seconds {
        0..=59 => crate::t("ago-just-now"),
        60..=3_599 => crate::t1("ago-minutes", "count", seconds / 60),
        3_600..=86_399 => crate::t1("ago-hours", "count", seconds / 3_600),
        86_400..=172_799 => crate::t("ago-yesterday"),
        _ => crate::t1("ago-days", "count", seconds / 86_400),
    }
}

fn span(seconds: i64) -> String {
    match seconds.max(0) {
        0..=59 => crate::t("span-under-minute"),
        60..=3_599 => crate::t1("span-minutes", "count", seconds / 60),
        3_600..=86_399 => crate::t1("span-hours", "count", seconds / 3_600),
        _ => crate::t1("span-days", "count", seconds / 86_400),
    }
}

fn retention_label(seconds: i64) -> String {
    if seconds % 86_400 == 0 && seconds != 86_400 {
        crate::t1("retention-days", "count", seconds / 86_400)
    } else {
        crate::t1("retention-hours", "count", (seconds / 3_600).max(1))
    }
}

/// Settings' activity log: the newest lines shown, the rest folded.
pub const LOG_SHOWN: usize = 8;

const RETENTION_CHOICES: [i64; 4] = [3_600, 86_400, 604_800, 2_592_000];

/// How often an open page's feed compares the device cards with what it
/// last sent: the longest a state change waits before the page shows it.
const DEVICE_LOOK_INTERVAL: Duration = Duration::from_secs(1);

// ---- Shared view models ---------------------------------------------------

/// The device states, as dot plus word, Paused (from the phone's lock
/// screen) among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Playing,
    Ready,
    NeedsTap,
    Paused,
    Offline,
    Off,
}

impl Status {
    pub fn word(self) -> String {
        crate::t(match self {
            Self::Playing => "status-playing",
            Self::Ready => "status-ready",
            Self::NeedsTap | Self::Paused => "status-paused",
            Self::Offline => "status-offline",
            Self::Off => "status-off",
        })
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Ready => "ready",
            Self::NeedsTap => "attention",
            Self::Paused | Self::Off => "off",
            Self::Offline => "offline",
        }
    }
}

pub struct TagRow {
    pub tag: String,
    pub uses: String,
}

pub struct DeviceRow {
    /// Server outputs: the hardware key; browsers: the store ID.
    pub key: String,
    pub anchor: String,
    /// The ID agents use.
    pub name: String,
    /// The display name (the ID when none was given).
    pub label: String,
    pub server: bool,
    pub icon: &'static str,
    pub status: Status,
    pub tags: Vec<String>,
    /// Server outputs: the hardware's own name.
    pub hardware: String,
    /// Server outputs: the OS's default output right now.
    pub system_default: bool,
    pub enabled: bool,
    pub hidden: bool,
    pub browser: String,
    pub output: String,
    pub connection: String,
    pub seen: String,
    /// Tags in use elsewhere, for the tag field's suggestions.
    pub suggestions: Vec<TagRow>,
    pub open: bool,
    /// In no workspace: no agent can reach it.
    pub no_workspace: bool,
    /// The workspaces it is in, by name (Settings › Devices).
    pub workspaces: Vec<String>,
    /// Its place in the workspace's default order (Devices), from 1.
    pub number: usize,
    /// Playback: master volume in percent, queue length,
    /// sounds at once, and the server's ceilings for the last two.
    pub master_volume: u32,
    pub queue_items: usize,
    pub mix_streams: usize,
    pub queue_ceiling: usize,
    pub mix_ceiling: usize,
}

impl DeviceRow {
    pub fn action(&self) -> String {
        if self.server {
            format!("/outputs/{}", encode(&self.key))
        } else {
            format!("/browsers/{}", self.key)
        }
    }
}

fn server_icon(output: &ServerOutput) -> &'static str {
    let name = output.os_name.as_deref().unwrap_or("").to_ascii_lowercase();
    if ["headphone", "headset", "airpods", "bluetooth", "earbud"]
        .iter()
        .any(|word| name.contains(word))
    {
        "headphones"
    } else if ["hdmi", "displayport", "monitor", "display"]
        .iter()
        .any(|word| name.contains(word))
    {
        "monitor"
    } else {
        "speaker"
    }
}

fn browser_icon(browser: Option<&str>) -> &'static str {
    match browser {
        Some(label) if label.ends_with("iPadOS") => "tablet",
        Some(label) if label.ends_with("iOS") || label.ends_with("Android") => "smartphone",
        Some(_) => "laptop",
        None => "smartphone",
    }
}

/// A device an item went to: its ID (for marking "this browser") and its
/// display name.
pub struct Target {
    pub id: String,
    pub label: String,
}

/// One activity item as the pages show it.
pub struct ItemRow {
    pub id: String,
    pub at: i64,
    pub agent: String,
    /// "speech", "sound “done”", "audio file".
    pub kind: String,
    /// The quote on Home: speech text in quotes, or "Sound “done”".
    pub quote: String,
    pub text: Option<String>,
    pub speech: bool,
    pub devices: String,
    /// The devices it went to, for Activity's chips.
    pub targets: Vec<Target>,
    /// "tag phones" when sent to a tag.
    pub target: String,
    pub sent_to: String,
    pub result: String,
    pub problem: bool,
    /// Stopped by someone (Activity says so; other ends go unsaid).
    pub stopped: bool,
    /// A sound from a soundboard, not speech or a file.
    pub cue: bool,
    /// Why it wasn't played: in a line ("nothing was listening"), and as a
    /// sentence ("Nothing was listening."); then the server's own message.
    pub reason: Option<String>,
    pub reason_sentence: Option<String>,
    pub error: Option<String>,
    pub playing: bool,
}

/// A failure message, said plainly: the message key of its reason
/// (`reason-…`, and `reason-…-sentence`).
fn failure_reason(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("nothing listening") {
        "reason-nothing-listening"
    } else if error.contains("output") {
        "reason-speaker"
    } else if error.contains("timed out") {
        "reason-timed-out"
    } else if error.contains("duration") || error.contains("too long") {
        "reason-too-long"
    } else if error.contains("format") || error.contains("invalid") {
        "reason-unreadable"
    } else if error.contains("provider")
        || error.contains("utterpipe")
        || error.contains("synthesis")
    {
        "reason-engine"
    } else {
        "reason-other"
    }
}

impl ItemRow {
    /// History's line: what was said when kept, else who and what.
    pub fn line(&self) -> String {
        match &self.text {
            Some(text) if self.speech => text.clone(),
            _ => format!("{} · {}", self.agent, self.kind),
        }
    }

    /// Home's "Earlier" line.
    pub fn summary(&self) -> String {
        match (&self.text, self.speech) {
            (Some(cue), false) if self.cue => {
                let mut chars = cue.chars();
                let name: String = chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                });
                format!(
                    "{} · {}",
                    crate::t1("summary-sound", "name", name),
                    self.agent
                )
            }
            _ => format!("{} · {}", self.agent, self.kind),
        }
    }
}

fn agent_label(agent: &AgentRef, tokens: &HashMap<i64, String>) -> String {
    match agent {
        AgentRef::Token(id) => tokens
            .get(id)
            .cloned()
            .unwrap_or_else(|| crate::t("agent-removed")),
        AgentRef::Client(Some(name)) => crate::t1("agent-no-key", "name", name.to_string()),
        AgentRef::Client(None) => crate::t("agent-without-key"),
    }
}

fn item_row(
    item: &ActivityItem,
    tokens: &HashMap<i64, String>,
    labels: &HashMap<String, String>,
) -> ItemRow {
    let (result, problem) = match item.state {
        PlaybackState::Accepted => ("result-waiting", false),
        PlaybackState::Playing => ("result-playing", false),
        PlaybackState::Completed => ("result-played", false),
        PlaybackState::Interrupted => ("result-stopped", false),
        PlaybackState::Failed => ("result-not-played", true),
    };
    let (kind, quote) = match item.kind {
        ActivityKind::Speech => (
            crate::t("kind-speech"),
            item.text.as_deref().map_or_else(
                || crate::t("quote-speech"),
                |text| crate::t1("quote-text", "text", text.to_owned()),
            ),
        ),
        ActivityKind::Cue => {
            let cue = item.text.as_deref().unwrap_or("cue").to_owned();
            (
                crate::t1("kind-sound", "name", cue.clone()),
                crate::t1("quote-sound", "name", cue),
            )
        }
        ActivityKind::Audio => (crate::t("kind-audio"), crate::t("quote-audio")),
    };
    let names: Vec<String> = item
        .devices
        .iter()
        .map(|name| {
            labels
                .get(&name.to_string())
                .cloned()
                .unwrap_or_else(|| name.to_string())
        })
        .collect();
    let devices = names.join(", ");
    let reached = if devices.is_empty() {
        crate::t("sent-nothing-listening")
    } else {
        devices.clone()
    };
    let sent_to = match &item.tag {
        Some(tag) => format!("{} · {reached}", crate::t1("sent-tag", "tag", tag.clone())),
        None => reached,
    };
    let reason = (item.state == PlaybackState::Failed)
        .then(|| failure_reason(item.error.as_deref().unwrap_or_default()));
    ItemRow {
        id: item.id.to_string(),
        at: item.created_at,
        agent: agent_label(&item.agent, tokens),
        kind,
        quote,
        text: item.text.clone(),
        speech: item.kind == ActivityKind::Speech,
        devices,
        targets: item
            .devices
            .iter()
            .zip(names)
            .map(|(id, label)| Target {
                id: id.to_string(),
                label,
            })
            .collect(),
        target: match &item.tag {
            Some(tag) => crate::t1("sent-tag", "tag", tag.clone()),
            None => String::new(),
        },
        sent_to,
        result: crate::t(result),
        problem,
        stopped: item.state == PlaybackState::Interrupted,
        cue: item.kind == ActivityKind::Cue,
        reason: reason.map(crate::t),
        reason_sentence: reason.map(|key| crate::t(&format!("{key}-sentence"))),
        error: item.error.clone(),
        playing: item.state == PlaybackState::Playing,
    }
}

impl AppState {
    async fn token_names(&self, user: UserId) -> HashMap<i64, String> {
        blocking(&self.store, move |store| store.user(user).tokens())
            .await
            .map(|tokens| {
                tokens
                    .into_iter()
                    .map(|token| (token.id, token.name))
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn can_sign_out(&self) -> bool {
        self.auth.needs_password().await
    }

    /// Save Settings and the device groups as they are now; false if the
    /// file couldn't be written (the change still holds until a restart).
    async fn save_settings(&self) -> bool {
        let file = self.setup.settings.clone();
        let wanted =
            crate::web::settings::WebSettings::current(self.setup.server.devices().groups());
        matches!(
            tokio::task::spawn_blocking(move || file.save(&wanted)).await,
            Ok(Ok(()))
        )
    }

    /// Items playing or waiting: Stop all's badge.
    fn live_count(&self) -> usize {
        self.setup.server.activity().live(None).len()
    }

    /// Every device's display name by its ID, for activity lines.
    async fn device_labels(&self, user: UserId) -> HashMap<String, String> {
        self.device_rows(user)
            .await
            .into_iter()
            .map(|row| (row.name, row.label))
            .collect()
    }

    /// Every device with its state now: server outputs, then browsers.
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
            .map(|output| {
                let status = if !output.enabled || output.hidden {
                    Status::Off
                } else if !output.connected {
                    Status::Offline
                } else if playing(&output.name) {
                    Status::Playing
                } else {
                    Status::Ready
                };
                let key = output.key().to_owned();
                let label = output.display_name().to_owned();
                // The OS's name, unless it is already the title.
                let hardware = output
                    .os_name
                    .clone()
                    .filter(|os_name| *os_name != label)
                    .unwrap_or_default();
                DeviceRow {
                    anchor: anchor("out", &key),
                    icon: server_icon(&output),
                    label,
                    hardware,
                    system_default: output.is_default,
                    key,
                    server: true,
                    status,
                    name: output.name,
                    tags: output.tags,
                    enabled: output.enabled,
                    hidden: output.hidden,
                    browser: String::new(),
                    output: String::new(),
                    connection: String::new(),
                    seen: String::new(),
                    suggestions: Vec::new(),
                    open: false,
                    no_workspace: false,
                    workspaces: Vec::new(),
                    number: 0,
                    master_volume: 100,
                    queue_items: 0,
                    mix_streams: 0,
                    queue_ceiling: 0,
                    mix_ceiling: 0,
                }
            })
            .collect();
        let browsers: Vec<Device> = blocking(&self.store, move |store| store.user(user).devices())
            .await
            .unwrap_or_default();
        let streams = &self.setup.streams;
        rows.extend(
            browsers
                .into_iter()
                .filter(|device| device.kind == DeviceKind::Browser)
                .map(|device| {
                    let report = streams.page_report(device.id);
                    let client = streams.client_info(device.id);
                    let connected = streams.is_connected(device.id);
                    let page_state = report.as_ref().map(|report| report.state);
                    let status = if !device.enabled {
                        Status::Off
                    } else if !connected {
                        Status::Offline
                    } else {
                        match page_state {
                            Some(PageState::NeedsTap) => Status::NeedsTap,
                            Some(PageState::Paused) => Status::Paused,
                            _ if playing(&device.name) => Status::Playing,
                            _ => Status::Ready,
                        }
                    };
                    let connection = match (status, client.route) {
                        (Status::Offline | Status::Off, _) => "—".to_owned(),
                        (Status::NeedsTap, _) => crate::t("connection-paused-browser"),
                        (Status::Paused, _) => crate::t("connection-paused-device"),
                        (_, Some("tcp")) => crate::t("connection-tcp"),
                        _ => crate::t("connection-connected"),
                    };
                    DeviceRow {
                        key: device.id.to_string(),
                        anchor: anchor("browser", &device.id.to_string()),
                        icon: browser_icon(client.browser.as_deref()),
                        server: false,
                        status,
                        tags: device.tags,
                        hardware: String::new(),
                        system_default: false,
                        enabled: device.enabled,
                        hidden: false,
                        browser: client.browser.unwrap_or_else(|| "—".into()),
                        output: if connected {
                            report
                                .and_then(|report| report.output)
                                .unwrap_or_else(|| crate::t("listen-default-output"))
                        } else {
                            "—".into()
                        },
                        connection,
                        seen: if connected {
                            crate::t("seen-now")
                        } else {
                            device
                                .last_seen_at
                                .map_or_else(|| crate::t("seen-never"), ago)
                        },
                        label: device.label.unwrap_or_else(|| device.name.clone()),
                        name: device.name,
                        suggestions: Vec::new(),
                        open: false,
                        no_workspace: false,
                        workspaces: Vec::new(),
                        number: 0,
                        master_volume: 100,
                        queue_items: 0,
                        mix_streams: 0,
                        queue_ceiling: 0,
                        mix_ceiling: 0,
                    }
                }),
        );
        let store = self.store.clone();
        let unassigned =
            tokio::task::spawn_blocking(move || store.user(user).devices_without_workspace())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        let (queue_ceiling, mix_ceiling) = self.setup.server.profile_queue_limits();
        for row in &mut rows {
            let limits = crate::playback::device_limits(&row.name);
            row.master_volume =
                percent(limits.map_or(1.0, |limits| f64::from(limits.master_volume)));
            row.queue_items = limits
                .and_then(|limits| limits.queue_items)
                .map_or(queue_ceiling, |items| items.min(queue_ceiling));
            row.mix_streams = limits
                .and_then(|limits| limits.mix_streams)
                .map_or(mix_ceiling, |streams| streams.min(mix_ceiling));
            (row.queue_ceiling, row.mix_ceiling) = (queue_ceiling, mix_ceiling);
        }
        for row in &mut rows {
            row.no_workspace = unassigned.contains(&row.name);
        }
        rows
    }

    /// Everything a device card shows except "Last seen", which ages on its
    /// own: when this changes, the Devices page has to redraw.
    async fn devices_fingerprint(&self, user: UserId) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let groups = self.setup.server.devices().groups();
        (groups.this_computer(), groups.browsers()).hash(&mut hasher);
        for row in self.device_rows(user).await {
            (
                &row.key,
                &row.name,
                &row.label,
                row.status,
                &row.tags,
                &row.hardware,
                row.system_default,
                row.enabled,
                row.hidden,
                &row.browser,
                &row.output,
                &row.connection,
            )
                .hash(&mut hasher);
            row.no_workspace.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// The workspace's voice can't speak, so agents' speech fails.
    async fn cant_speak(&self, workspace: &crate::store::Workspace) -> bool {
        let voice = workspace.voice.clone();
        let os = self.setup.server.os_default();
        tokio::task::spawn_blocking(move || voice_problem(voice.as_ref(), &os))
            .await
            .ok()
            .flatten()
            .is_some()
    }

    /// Activity's live part: what plays, what waits, what needs a tap, and
    /// the last few that ended.
    /// What's playing and what played in one workspace.
    async fn activity_view(
        &self,
        user: UserId,
        here: Option<String>,
        workspace: &crate::store::Workspace,
        base: String,
    ) -> ActivityView {
        let namespace = Some(crate::playback::Namespace::Workspace(workspace.id.get()));
        let cant_speak = self.cant_speak(workspace).await;
        let tokens = self.token_names(user).await;
        let rows = self.device_rows(user).await;
        // This browser, when it is one of the user's browser devices (its
        // card says whether it is listening).
        let here = here.and_then(|name| {
            rows.iter()
                .find(|row| !row.server && row.name == name)
                .map(|row| (row.name.clone(), row.label.clone()))
        });
        let labels: HashMap<String, String> = rows
            .iter()
            .map(|row| (row.name.clone(), row.label.clone()))
            .collect();
        let activity = self.setup.server.activity();
        let live: Vec<ItemRow> = activity
            .live(namespace)
            .iter()
            .map(|item| item_row(item, &tokens, &labels))
            .collect();
        let (mine, others): (Vec<_>, Vec<_>) = live.into_iter().partition(|item| {
            here.as_ref()
                .is_some_and(|(name, _)| item.targets.iter().any(|target| &target.id == name))
        });
        let split = |items: Vec<ItemRow>| -> (Vec<ItemRow>, Vec<ItemRow>) {
            let (mut playing, mut waiting): (Vec<_>, Vec<_>) =
                items.into_iter().partition(|item| item.playing);
            // Between two items nothing plays for a moment: show the next.
            if playing.is_empty() && !waiting.is_empty() {
                playing.push(waiting.remove(0));
            }
            (playing, waiting)
        };
        // What plays here is on the browser's card; what waits is listed.
        let here = here.map(|(_, label)| Here {
            label,
            waiting: mine.into_iter().filter(|item| !item.playing).collect(),
        });
        let (playing, waiting) = if here.is_some() {
            others.into_iter().partition(|item| item.playing)
        } else {
            split(others)
        };
        let groups = self.setup.server.devices().groups();
        let attention = rows
            .into_iter()
            .filter(|row| {
                row.status == Status::NeedsTap
                    && if row.server {
                        groups.this_computer()
                    } else {
                        groups.browsers()
                    }
            })
            .collect();
        let recent = activity
            .recent(namespace, 50)
            .iter()
            .filter(|item| item.state.is_terminal())
            .take(3)
            .map(|item| item_row(item, &tokens, &labels))
            .collect();
        ActivityView {
            base,
            here,
            playing,
            waiting,
            attention,
            cant_speak,
            recent,
        }
    }
}

// ---- Header and live fragments --------------------------------------------

#[derive(Template)]
#[template(path = "fragments/stop.html")]
struct StopButton {
    live: usize,
}

pub struct ActivityView {
    /// This browser's own items, first and always shown, when it is a
    /// device that's switched on.
    pub here: Option<Here>,
    /// With `here`: what plays on other devices, folded; else everything.
    pub playing: Vec<ItemRow>,
    pub waiting: Vec<ItemRow>,
    /// Devices that need a tap on the device itself.
    pub attention: Vec<DeviceRow>,
    /// The workspace's voice can't speak, so agents' speech fails.
    pub cant_speak: bool,
    pub recent: Vec<ItemRow>,
    /// The workspace's address prefix, for links to its pages.
    pub base: String,
}

impl ActivityView {
    /// The folded "Other devices" line: "1 playing, 2 waiting".
    pub fn others_summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.playing.is_empty() {
            parts.push(crate::t1("queue-playing", "count", self.playing.len()));
        }
        if !self.waiting.is_empty() {
            parts.push(crate::t1("queue-waiting", "count", self.waiting.len()));
        }
        if parts.is_empty() {
            crate::t("queue-nothing")
        } else {
            parts.join(", ")
        }
    }
}

/// This browser on Activity.
pub struct Here {
    pub label: String,
    pub waiting: Vec<ItemRow>,
}

/// Which device this browser is, as its pages last learnt: a display hint
/// set by the page's script, not a credential (the device's own cookie
/// stays on `/listen`). It only chooses which items
/// Activity puts first, and only among the signed-in user's devices.
const HERE_COOKIE: &str = "ask_here";

fn here_hint(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == HERE_COOKIE)
        .map(|(_, value)| value.to_owned())
        .filter(|value| !value.is_empty())
}

#[derive(Template)]
#[template(path = "fragments/activity.html")]
struct ActivityFragment {
    view: ActivityView,
}

// ---- Activity -------------------------------------------------------------

pub struct Step {
    pub number: u8,
    pub title: String,
    pub done: bool,
    pub active: bool,
}

#[derive(Template)]
#[template(path = "welcome.html")]
struct WelcomePage {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    steps: Vec<Step>,
    /// The server listens beyond this computer: "without a key" says what
    /// that means up front, not behind an info icon.
    reachable_from_network: bool,
    /// After "Without a key": the commands that connect an agent without one.
    keyless: Vec<Command>,
    /// The workspace's voice can't speak, so agents' speech would fail.
    cant_speak: bool,
}

#[derive(Deserialize)]
struct ActivityQuery {
    /// `keyless` after the guide's "Without a key".
    #[serde(default)]
    connect: String,
}

/// "Skip setup" is remembered in this browser only: a cookie the server
/// reads so the guide never flashes before Activity.
const SKIP_SETUP_COOKIE: &str = "ask_setup";

fn setup_skipped(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == SKIP_SETUP_COOKIE && value == "skipped")
}

/// `POST /setup/skip`: Activity from now on, in this browser.
async fn skip_setup(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/activity");
    let secure = if client.https { "; Secure" } else { "" };
    let mut response = back("/activity");
    if let Ok(value) = header::HeaderValue::from_str(&format!(
        "{SKIP_SETUP_COOKIE}=skipped; Path=/; SameSite=Strict; Max-Age=31536000{secure}"
    )) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[derive(Template)]
#[template(path = "activity.html")]
struct ActivityPage {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    view: ActivityView,
}

/// `/`: the listen page, where most visits start; its gear leads to the
/// full app. A workspace's own address (`/w/<id>`) is its Activity.
async fn landing(
    state: State<AppState>,
    client: Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
    query: Query<ActivityQuery>,
) -> Response {
    if scope.is_none() {
        // This computer is signed in on the way, as on any page; anyone
        // else signs in on the listen page itself.
        return match state
            .auth
            .require_session(&headers, client.https, "/listen")
            .await
        {
            Err(response)
                if response
                    .headers()
                    .get(header::LOCATION)
                    .is_some_and(|to| to != "/login") =>
            {
                response
            }
            _ => Redirect::to("/listen").into_response(),
        };
    }
    activity(state, client, scope, headers, query).await
}

async fn activity(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
    Query(query): Query<ActivityQuery>,
) -> Response {
    let session = signed_in!(state, client, headers, "/activity");
    let user = session.user.id;
    let (shell, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let base = shell.base.clone();
    let tokens = state.token_names(user).await;
    let rows = state.device_rows(user).await;
    let groups = state.setup.server.devices().groups();
    let has_device = rows.iter().any(|row| {
        row.enabled
            && !row.hidden
            && if row.server {
                groups.this_computer()
            } else {
                groups.browsers()
            }
    });
    // The guide is a tutorial with no memory of its own: it shows while
    // the saved setup lacks a device or an agent, unless this browser
    // skipped it. Agents without a key are accepted on this computer from
    // the start, so that alone is no agent: one has to have called.
    let guest_called = blocking(&state.store, |store| store.guest_has_called())
        .await
        .unwrap_or(false);
    let has_agent = !tokens.is_empty() || guest_called;
    let set_up = has_device && has_agent;
    if !set_up && !setup_skipped(&headers) {
        let steps = vec![
            Step {
                number: 1,
                title: crate::t("step-hear"),
                done: has_device,
                active: !has_device,
            },
            Step {
                number: 2,
                title: crate::t("step-agent"),
                done: has_agent,
                active: has_device && !has_agent,
            },
        ];
        return page(
            StatusCode::OK,
            WelcomePage {
                nav: "activity",
                cant_speak: state.cant_speak(&current).await,
                can_sign_out: state.can_sign_out().await,
                live: state.live_count(),
                shell,
                steps,
                reachable_from_network: state
                    .setup
                    .network
                    .http
                    .iter()
                    .any(|address| !address.ip().is_loopback()),
                keyless: if query.connect == "keyless" {
                    connect_commands(&mcp_url(&headers, &client), None)
                } else {
                    Vec::new()
                },
            },
        );
    }
    page(
        StatusCode::OK,
        ActivityPage {
            nav: "activity",
            can_sign_out: state.can_sign_out().await,
            live: state.live_count(),
            shell,
            view: state
                .activity_view(user, here_hint(&headers), &current, base)
                .await,
        },
    )
}

async fn activity_fragment(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/activity");
    let user = session.user.id;
    let (shell, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let base = shell.base;
    page(
        StatusCode::OK,
        ActivityFragment {
            view: state
                .activity_view(user, here_hint(&headers), &current, base)
                .await,
        },
    )
}

async fn stop_fragment(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/activity");
    page(
        StatusCode::OK,
        StopButton {
            live: state.live_count(),
        },
    )
}

/// "Stop speaking": stop every device and clear every queue.
async fn stop(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/activity");
    if let Err(error) = state.setup.server.playback().emergency_stop().await {
        tracing::warn!(%error, "stop from the web UI failed");
    }
    done(&headers, "/activity")
}

/// Home's "Play test": a sentence on every device that can play now.
/// Play test on Activity and the setup guide: the workspace the address
/// names, on its devices, recorded in its activity.
async fn test_sentence(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/activity");
    let user = session.user.id;
    let (_, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let ids = state
        .setup
        .server
        .speak_from_web("Hello from Agent Speak.", Some((user, current.id)))
        .await;
    if !headers.contains_key("hx-request") {
        return back("/activity");
    }
    let labels = state.device_labels(session.user.id).await;
    let devices: Vec<String> = ids
        .iter()
        .map(|id| labels.get(id).cloned().unwrap_or_else(|| id.clone()))
        .collect();
    page(
        StatusCode::OK,
        TestResult {
            devices: devices.join(", "),
        },
    )
}

/// Play test's answer, beside the button.
#[derive(Template)]
#[template(path = "fragments/test_result.html")]
struct TestResult {
    devices: String,
}

/// The live feed: `activity` when items change (coalesced), `devices`
/// within a second of any change a device card shows (its state, connection,
/// output, name, tags or switch), and `tick` every few seconds for the
/// relative times.
async fn events(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/activity");
    let user = session.user.id;
    let mut changes = state.setup.server.activity().subscribe();
    let shutdown = state.setup.shutdown.clone();
    let stream = feed(move |sender| async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        let mut look = tokio::time::interval(DEVICE_LOOK_INTERVAL);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut shown = state.devices_fingerprint(user).await;
        loop {
            tokio::select! {
                _ = look.tick() => {
                    let now = state.devices_fingerprint(user).await;
                    if now != shown {
                        shown = now;
                        if sender.send(signal("devices")).await.is_err() {
                            break;
                        }
                    }
                }
                () = shutdown.cancelled() => break,
                change = changes.recv() => {
                    if matches!(change, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                    // Coalesce bursts (accepted, playing, completed) into one.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    while changes.try_recv().is_ok() {}
                    if sender.send(signal("activity")).await.is_err() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    if sender.send(signal("tick")).await.is_err() {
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

/// A feed event that only says something changed. It carries a data line
/// all the same: browsers drop SSE events whose data is empty, so without
/// one `EventSource` never fires.
fn signal(name: &'static str) -> Event {
    Event::default().event(name).data("1")
}

/// A stream fed by a task, without another dependency.
pub(crate) fn feed<F, Fut>(produce: F) -> impl Stream<Item = Result<Event, Infallible>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<Event>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    tokio::spawn(super::i18n::carry(produce(sender)));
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
    live: usize,
    shell: Shell,
    items: Vec<ItemRow>,
    only_problems: bool,
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    show: String,
}

async fn history(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    Query(query): Query<HistoryQuery>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    // Keep the query (an open card, a filter) through the automatic sign-in.
    let here = uri
        .path_and_query()
        .map_or("/history", |path| path.as_str());
    let session = signed_in!(state, client, headers, here);
    let (shell, current) = match state.shell(session.user.id, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let tokens = state.token_names(session.user.id).await;
    let labels = state.device_labels(session.user.id).await;
    let only_problems = query.show == "not-played";
    let activity = state.setup.server.activity();
    let items = activity
        .recent(
            Some(crate::playback::Namespace::Workspace(current.id.get())),
            1_000,
        )
        .iter()
        .filter(|item| !only_problems || item.state == PlaybackState::Failed)
        .map(|item| item_row(item, &tokens, &labels))
        .collect();
    page(
        StatusCode::OK,
        HistoryPage {
            nav: "activity",
            can_sign_out: state.can_sign_out().await,
            live: state.live_count(),
            shell,
            items,
            only_problems,
        },
    )
}

// ---- Devices --------------------------------------------------------------

#[derive(Template)]
#[template(path = "devices.html")]
struct DevicesPage {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    /// The workspace's devices in its default order.
    cards: Vec<DeviceRow>,
    /// The devices it could add (not hidden, not in it yet).
    others: Vec<DeviceRow>,
    /// A refusal: shown in the open pop-up, else above the list.
    error: Option<String>,
    top_error: Option<String>,
    /// Browsers and phones are switched on: Connect device is offered.
    can_connect: bool,
}

#[derive(Deserialize, Default)]
struct DevicesQuery {
    /// A device's pop-up to open with the page (its anchor).
    #[serde(default)]
    open: String,
    #[serde(default)]
    error: String,
}

/// What a device change's `error` code means.
fn device_error(code: &str) -> Option<String> {
    match code {
        "" => None,
        "name" => Some(crate::t("error-device-id")),
        "tag" => Some(crate::t("error-tag")),
        "label" => Some(crate::t("error-device-name")),
        "save" => Some(crate::t("error-not-saved")),
        "playback" => Some(crate::t("error-playback")),
        _ => Some(crate::t("error-generic")),
    }
}

/// The tags each device could take, from the other devices', and the
/// pop-up to open.
fn tag_suggestions(rows: &mut [DeviceRow], open: &str) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows.iter() {
        for tag in &row.tags {
            *counts.entry(tag.clone()).or_default() += 1;
        }
    }
    for row in rows.iter_mut() {
        row.open = row.anchor == open;
        row.suggestions = counts
            .iter()
            .filter(|(tag, _)| !row.tags.contains(tag))
            .map(|(tag, uses)| TagRow {
                tag: tag.clone(),
                uses: if *uses == 1 {
                    "1 device".into()
                } else {
                    format!("{uses} devices")
                },
            })
            .collect();
    }
}

/// The workspace's devices in its default order: the saved entries, then
/// the rest by ID, as agents get it.
fn in_order(
    rows: Vec<DeviceRow>,
    card: &WorkspaceCard,
    saved: &[crate::devices::Selector],
) -> (Vec<DeviceRow>, Vec<DeviceRow>) {
    let inside = |row: &DeviceRow| {
        card.devices
            .iter()
            .any(|chip| chip.on && chip.value == row.name)
    };
    let (mut cards, others): (Vec<DeviceRow>, Vec<DeviceRow>) =
        rows.into_iter().partition(|row| inside(row));
    let place = |row: &DeviceRow| {
        saved
            .iter()
            .position(|entry| *entry == crate::devices::Selector::Device(row.name.clone()))
            .unwrap_or(usize::MAX)
    };
    cards.sort_by(|a, b| place(a).cmp(&place(b)).then_with(|| a.name.cmp(&b.name)));
    for (index, row) in cards.iter_mut().enumerate() {
        row.number = index + 1;
    }
    let others = others.into_iter().filter(|row| !row.hidden).collect();
    (cards, others)
}

async fn devices(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    Query(query): Query<DevicesQuery>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    // Keep the query (an open pop-up) through the automatic sign-in.
    let here = uri
        .path_and_query()
        .map_or("/devices", |path| path.as_str());
    let session = signed_in!(state, client, headers, here);
    let user = session.user.id;
    let (shell, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let mut rows = state.device_rows(user).await;
    tag_suggestions(&mut rows, &query.open);
    let cards = match workspace_cards(&state, user, &mcp_url(&headers, &client), &rows).await {
        Ok(cards) => cards,
        Err(response) => return response,
    };
    let Some(card) = cards.iter().find(|card| card.slug == current.slug) else {
        return (StatusCode::NOT_FOUND, "no such workspace\n").into_response();
    };
    let id = current.id;
    let saved = match blocking(&state.store, move |store| store.workspace_policy(id)).await {
        Ok(policy) => policy.default_order,
        Err(response) => return response,
    };
    // Hidden outputs show only in Settings › Devices. A group switched off
    // takes its devices out of every workspace; they can't be added back
    // until it's on.
    rows.retain(|row| !row.hidden);
    let groups = state.setup.server.devices().groups();
    for row in &mut rows {
        if !group_on(row, groups) {
            row.status = Status::Off;
        }
    }
    let (cards, mut others) = in_order(rows, card, &saved);
    others.retain(|row| group_on(row, groups));
    let can_connect = groups.browsers();
    let error = device_error(&query.error);
    let top_error = error.clone().filter(|_| !cards.iter().any(|row| row.open));
    page(
        StatusCode::OK,
        DevicesPage {
            nav: "devices",
            can_sign_out: state.can_sign_out().await,
            live: state.live_count(),
            shell,
            cards,
            others,
            error,
            top_error,
            can_connect,
        },
    )
}

/// One change to a device, from its card.
#[derive(Deserialize)]
struct DeviceChange {
    action: String,
    /// Playback: master volume in percent, queue, sounds at once.
    master_volume: Option<u32>,
    queue_items: Option<String>,
    mix_streams: Option<String>,
    #[serde(default)]
    value: String,
    /// Rename: the new ID (`value` is the display name).
    id: Option<String>,
    /// The tag field: a chip's ×, or a suggestion picked.
    remove: Option<String>,
    pick: Option<String>,
    /// Where to come back to: `settings`, or the Devices tab.
    #[serde(default)]
    from: String,
}

impl DeviceChange {
    /// The tag field posts `action=tags` with what was pressed; make that
    /// one `tag-add` or `tag-remove`.
    fn normalized(mut self) -> Self {
        if self.action == "tags" {
            if let Some(tag) = self.remove.take() {
                self.action = "tag-remove".into();
                self.value = tag;
            } else {
                self.action = "tag-add".into();
                if let Some(tag) = self.pick.take() {
                    self.value = tag;
                }
            }
        }
        self
    }

    /// Back to the page the change came from, with the device's pop-up
    /// (`open`) still open.
    fn back(&self, open: &str, error: Option<&str>) -> Response {
        let page = if self.from == "settings" {
            "/settings"
        } else {
            "/devices"
        };
        let mut query = Vec::new();
        if !open.is_empty() {
            query.push(format!("open={open}"));
        }
        if let Some(error) = error {
            query.push(format!("error={error}"));
        }
        if query.is_empty() {
            back(page)
        } else {
            back(&format!("{page}?{}", query.join("&")))
        }
    }
}

/// One device's names, for clash checks: (key, ID, display name).
type InUse = Vec<(String, String, String)>;

#[allow(clippy::result_large_err)] // as for `blocking`
async fn names_in_use(state: &AppState, user: UserId) -> Result<InUse, Response> {
    let mut in_use: InUse = state
        .setup
        .server
        .devices()
        .server_outputs(Some(user))
        .await
        .iter()
        .map(|output| {
            (
                format!("out:{}", output.key()),
                output.name.clone(),
                output.display_name().to_owned(),
            )
        })
        .collect();
    let stored = blocking(&state.store, move |store| store.user(user).devices()).await?;
    in_use.extend(
        stored
            .into_iter()
            .filter(|device| device.kind == DeviceKind::Browser)
            .map(|device| {
                (
                    format!("browser:{}", device.id),
                    device.name.clone(),
                    device.label.unwrap_or(device.name),
                )
            }),
    );
    Ok(in_use)
}

/// Why a rename can't be saved: `name` for the ID, `label` for the display
/// name. An agent's `device` matches an ID first, then a display name in
/// any case, so neither may repeat another device's ID or display name.
fn rename_clash(in_use: &InUse, key: &str, id: &str, label: &str) -> Option<&'static str> {
    let others = in_use.iter().filter(|(other, _, _)| other != key);
    let label = label.to_lowercase();
    for (_, other_id, other_label) in others {
        if other_id == id || other_label.to_lowercase() == id.to_lowercase() {
            return Some("name");
        }
        if other_id.to_lowercase() == label || other_label.to_lowercase() == label {
            return Some("label");
        }
    }
    if crate::store::clean_label(label.as_str()).is_err() {
        return Some("label");
    }
    None
}

/// Tags: lowercase letters, digits and hyphens.
fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 32
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn with_tag(tags: &[String], action: &str, value: &str) -> Option<Vec<String>> {
    let mut tags = tags.to_vec();
    match action {
        "tag-add" => {
            let tag = value.trim().to_lowercase();
            if !valid_tag(&tag) {
                return None;
            }
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        "tag-remove" => tags.retain(|tag| tag != value),
        _ => {}
    }
    Some(tags)
}

/// Devices › Playback: saved, then in effect at once.
async fn save_playback(
    state: &AppState,
    user: UserId,
    actor: &str,
    name: &str,
    change: &DeviceChange,
    open: &str,
) -> Response {
    let number = |text: &Option<String>| -> Result<Option<u32>, ()> {
        match text.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(text) => text.parse().map(Some).map_err(|_| ()),
        }
    };
    let (Ok(queue), Ok(mix)) = (number(&change.queue_items), number(&change.mix_streams)) else {
        return change.back(open, Some("playback"));
    };
    let (name, actor) = (name.to_owned(), actor.to_owned());
    let master_volume = change.master_volume;
    let saved = blocking(&state.store, move |store| {
        let mut playback = store.device_playbacks()?.remove(&name).unwrap_or_default();
        if let Some(volume) = master_volume {
            playback.master_volume = f64::from(volume.min(100)) / 100.0;
        }
        if queue.is_some() {
            playback.queue_items = queue;
        }
        if mix.is_some() {
            playback.mix_streams = mix;
        }
        store
            .user(user)
            .set_device_playback(&name, &playback, &actor)?;
        crate::web::settings::apply_device_playback(store)
    })
    .await;
    match saved {
        Ok(()) => change.back(open, None),
        Err(response) if response.status() == StatusCode::UNPROCESSABLE_ENTITY => {
            change.back(open, Some("playback"))
        }
        Err(response) => response,
    }
}

/// A server output: on/off, hide/unhide, rename, tags.
async fn change_output(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Form(change): Form<DeviceChange>,
) -> Response {
    let session = signed_in!(state, client, headers, "/devices");
    let user = session.user.id;
    let change = change.normalized();
    let Some(output) = state
        .setup
        .server
        .devices()
        .server_outputs(Some(user))
        .await
        .into_iter()
        .find(|output| output.key() == key)
    else {
        return (StatusCode::NOT_FOUND, "no such output\n").into_response();
    };
    let open = anchor("out", &key);
    let mut settings = ServerOutputSettings {
        hardware_id: output.hardware_id.clone(),
        name: output.name.clone(),
        label: output.label.clone(),
        tags: output.tags.clone(),
        enabled: output.enabled,
        hidden: output.hidden,
    };
    if change.action == "playback" {
        // Saved settings first, so the output has a row to hold them.
        let name = output.name.clone();
        if let Err(response) = blocking(&state.store, move |store| {
            store.user(user).save_server_output(&settings)
        })
        .await
        {
            return response;
        }
        return save_playback(&state, user, &session.user.name, &name, &change, &open).await;
    }
    match change.action.as_str() {
        "on" => {
            settings.enabled = true;
            settings.hidden = false;
        }
        "off" => settings.enabled = false,
        // Hiding also switches it off (Devices board).
        "hide" => {
            settings.hidden = true;
            settings.enabled = false;
        }
        "unhide" => settings.hidden = false,
        "rename" => {
            let id = change
                .id
                .as_deref()
                .map_or(output.name.as_str(), str::trim)
                .to_owned();
            let label = change.value.trim().to_owned();
            let in_use = match names_in_use(&state, user).await {
                Ok(in_use) => in_use,
                Err(response) => return response,
            };
            // Blank, or the OS's own name: follow the OS's name.
            let label =
                (!label.is_empty() && Some(&label) != output.os_name.as_ref()).then_some(label);
            let shown = label
                .clone()
                .unwrap_or_else(|| output.os_name.clone().unwrap_or_else(|| id.clone()));
            if let Some(error) = rename_clash(&in_use, &format!("out:{key}"), &id, &shown) {
                return change.back(&open, Some(error));
            }
            settings.name = id;
            settings.label = label;
        }
        "tag-add" | "tag-remove" => match with_tag(&settings.tags, &change.action, &change.value) {
            Some(tags) => settings.tags = tags,
            None => return change.back(&open, Some("tag")),
        },
        _ => return (StatusCode::BAD_REQUEST, "unknown change\n").into_response(),
    }
    let open = if change.action == "hide" {
        String::new()
    } else {
        open
    };
    match blocking(&state.store, move |store| {
        store.user(user).save_server_output(&settings)
    })
    .await
    {
        Ok(()) => change.back(&open, None),
        Err(response) if response.status() == StatusCode::UNPROCESSABLE_ENTITY => {
            change.back(&open, Some("name"))
        }
        Err(response) => response,
    }
}

/// A browser device: on/off, rename, tags.
async fn change_browser(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(change): Form<DeviceChange>,
) -> Response {
    let session = signed_in!(state, client, headers, "/devices");
    let user = session.user.id;
    let change = change.normalized();
    let devices = match blocking(&state.store, move |store| store.user(user).devices()).await {
        Ok(devices) => devices,
        Err(response) => return response,
    };
    let Some(device) = devices
        .into_iter()
        .find(|device| device.id == id && device.kind == DeviceKind::Browser)
    else {
        return (StatusCode::NOT_FOUND, "no such device\n").into_response();
    };
    let open = anchor("browser", &id.to_string());
    if change.action == "remove" {
        let streams = state.setup.streams.clone();
        let (name, device_id) = (device.name.clone(), device.id);
        return match blocking(&state.store, move |store| {
            store.user(user).remove_device(&name)
        })
        .await
        {
            Ok(()) => {
                streams.remove(device_id);
                change.back("", None)
            }
            Err(response) => response,
        };
    }
    if change.action == "playback" {
        return save_playback(
            &state,
            user,
            &session.user.name,
            &device.name,
            &change,
            &open,
        )
        .await;
    }
    let result = match change.action.as_str() {
        "on" | "off" => {
            let enabled = change.action == "on";
            blocking(&state.store, move |store| {
                store.user(user).set_device_enabled(&device.name, enabled)
            })
            .await
        }
        "rename" => {
            let new_id = change
                .id
                .as_deref()
                .map_or(device.name.as_str(), str::trim)
                .to_owned();
            let label = change.value.trim().to_owned();
            let label = (!label.is_empty() && label != new_id).then_some(label);
            let shown = label.clone().unwrap_or_else(|| new_id.clone());
            let in_use = match names_in_use(&state, user).await {
                Ok(in_use) => in_use,
                Err(response) => return response,
            };
            if let Some(error) = rename_clash(&in_use, &format!("browser:{id}"), &new_id, &shown) {
                return change.back(&open, Some(error));
            }
            blocking(&state.store, move |store| {
                let devices = store.user(user);
                if new_id != device.name {
                    devices.rename_device(&device.name, &new_id)?;
                }
                devices.set_device_label(&new_id, label.as_deref())
            })
            .await
        }
        "tag-add" | "tag-remove" => {
            let Some(tags) = with_tag(&device.tags, &change.action, &change.value) else {
                return change.back(&open, Some("tag"));
            };
            blocking(&state.store, move |store| {
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                store.user(user).set_device_tags(&device.name, &tags)
            })
            .await
        }
        _ => return (StatusCode::BAD_REQUEST, "unknown change\n").into_response(),
    };
    match result {
        Ok(()) => change.back(&open, None),
        Err(response) if response.status() == StatusCode::UNPROCESSABLE_ENTITY => {
            change.back(&open, Some("name"))
        }
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct GroupForm {
    /// `this-computer` or `browsers`.
    group: String,
    /// `on` or `off`.
    action: String,
}

/// A group's switch on Devices: off, its devices are hidden and out of
/// agents' reach. Kept over a restart, with Settings.
async fn set_group(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<GroupForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/devices");
    let (user, actor) = (session.user.id, session.user.name.clone());
    let on = match form.action.as_str() {
        "on" => true,
        "off" => false,
        _ => return (StatusCode::BAD_REQUEST, "unknown change\n").into_response(),
    };
    let server_group = match form.group.as_str() {
        "this-computer" => true,
        "browsers" => false,
        _ => return (StatusCode::BAD_REQUEST, "unknown group\n").into_response(),
    };
    // Switched off, the group's devices leave every workspace (and its
    // order): they can't play there any more.
    if !on {
        if server_group && let Err(response) = state.save_unsaved_outputs(user).await {
            return response;
        }
        let leaving: Vec<String> = state
            .device_rows(user)
            .await
            .into_iter()
            .filter(|row| row.server == server_group)
            .map(|row| row.name)
            .collect();
        if let Err(response) = blocking(&state.store, move |store| {
            let scope = store.user(user);
            for found in scope.workspaces()? {
                let workspace = scope.workspace(&found.slug)?;
                let inside = workspace.device_names()?;
                let mut order = store.workspace_policy(workspace.id())?.default_order;
                let before = order.len();
                for name in leaving.iter().filter(|name| inside.contains(name)) {
                    workspace.set_device(name, false, &actor)?;
                }
                order.retain(|entry| {
                    !matches!(entry, crate::devices::Selector::Device(name) if leaving.contains(name))
                });
                if order.len() != before {
                    workspace.set_default_order(&order, &actor)?;
                }
            }
            Ok(())
        })
        .await
        {
            return response;
        }
        state.setup.server.notify_tools_changed().await;
    }
    let groups = state.setup.server.devices().groups();
    let (this_computer, browsers) = (groups.this_computer(), groups.browsers());
    if server_group {
        groups.set(on, browsers);
    } else {
        groups.set(this_computer, on);
    }
    if !state.save_settings().await {
        tracing::warn!("device group switches weren't saved");
        return back("/settings?open=devices&error=save");
    }
    back("/settings?open=devices")
}

// ---- Agents ---------------------------------------------------------------

pub struct AgentRow {
    pub name: String,
    /// Its pop-up's ID.
    pub anchor: String,
    pub last: String,
    pub created_at: i64,
    pub from: String,
    /// "Default · Client work", "Limited to Client work" or "No workspace".
    pub workspaces: String,
    /// The workspaces it is in, by name, for Settings' tags.
    pub workspace_names: Vec<String>,
    pub no_workspace: bool,
    /// Limited to one workspace: it can't leave it or join another.
    pub locked: bool,
    /// Its pop-up opens with the page.
    pub open: bool,
}

pub struct Command {
    pub tool: &'static str,
    pub label: String,
    pub text: String,
}

#[derive(Template)]
#[template(path = "agents.html")]
struct AgentsPage {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    /// The workspace's agents, and those it could add.
    agents: Vec<AgentRow>,
    others: Vec<AgentRow>,
    /// Agents without a key may use this workspace.
    guests: bool,
    /// Shown once, right after connecting.
    connected: Option<String>,
    commands: Vec<Command>,
    /// The Connect agent pop-up's refusal; it opens with the page.
    error: Option<String>,
    asking: bool,
    /// A refused rename, shown in that agent's pop-up.
    rename_error: Option<String>,
}

/// The command (or snippet) that connects each kind of agent, with its key
/// or, for agents accepted without one, without. Codex reads a bearer token
/// only from an environment variable.
fn connect_commands(url: &str, key: Option<&str>) -> Vec<Command> {
    let Some(key) = key else {
        return vec![
            Command {
                tool: "claude",
                label: "Claude Code".into(),
                text: format!("claude mcp add --scope user --transport http agent-speak {url}"),
            },
            Command {
                tool: "codex",
                label: "Codex".into(),
                text: format!("codex mcp add agent-speak --url {url}"),
            },
            Command {
                tool: "other",
                label: crate::t("command-other"),
                text: format!("MCP server URL:  {url}"),
            },
        ];
    };
    vec![
        Command {
            tool: "claude",
            label: "Claude Code".into(),
            text: format!(
                "claude mcp add --scope user --transport http agent-speak {url} \\\n  --header \"Authorization: Bearer {key}\""
            ),
        },
        Command {
            tool: "codex",
            label: "Codex".into(),
            text: format!(
                "codex mcp add agent-speak --url {url} \\\n  --bearer-token-env-var AGENT_SPEAK_TOKEN\n# where Codex runs, for example in ~/.profile:\nexport AGENT_SPEAK_TOKEN={key}"
            ),
        },
        Command {
            tool: "other",
            label: crate::t("command-other"),
            text: format!("MCP server URL:  {url}\nHeader:          Authorization: Bearer {key}"),
        },
    ]
}

/// The MCP address as this browser reaches the server.
fn mcp_url(headers: &HeaderMap, client: &Client) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let scheme = if client.https { "https" } else { "http" };
    format!("{scheme}://{host}/mcp")
}

/// What the Agents tab and Settings › Agents show of each key.
fn agent_rows(
    tokens: Vec<crate::store::AgentToken>,
    workspaces: &[crate::store::Workspace],
    open: &str,
) -> Vec<AgentRow> {
    let name = |slug: &str| {
        workspaces
            .iter()
            .find(|workspace| workspace.slug == slug)
            .map_or_else(|| slug.to_owned(), |workspace| workspace.name.clone())
    };
    tokens
        .into_iter()
        .map(|token| {
            let anchor = anchor("agent", &token.name);
            AgentRow {
                open: anchor == open,
                anchor,
                last: match token.last_used_at {
                    None => crate::t("agent-not-used"),
                    Some(at) if now() - at < 120 => crate::t("active-now"),
                    Some(at) => ago(at),
                },
                created_at: token.created_at,
                from: token.last_used_from.clone().unwrap_or_else(|| "—".into()),
                no_workspace: token.workspaces.is_empty(),
                locked: token.limited_to.is_some(),
                workspace_names: token.workspaces.iter().map(|slug| name(slug)).collect(),
                workspaces: match &token.limited_to {
                    Some(slug) => crate::t1("agents-limited", "workspace", name(slug)),
                    None if token.workspaces.is_empty() => crate::t("no-workspace"),
                    None => token
                        .workspaces
                        .iter()
                        .map(|slug| name(slug))
                        .collect::<Vec<_>>()
                        .join(" · "),
                },
                name: token.name,
            }
        })
        .collect()
}

/// The Agents tab of the workspace the address names.
#[allow(clippy::too_many_arguments)]
async fn agents_page(
    state: &AppState,
    user: UserId,
    scope: Option<&Scope>,
    connected: Option<(String, Vec<Command>)>,
    error: Option<String>,
    asking: bool,
    open: &str,
    rename_error: Option<String>,
) -> Response {
    let status = if error.is_some() || rename_error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    let (shell, current) = match state.shell(user, scope).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let listed = blocking(&state.store, move |store| {
        let scope = store.user(user);
        Ok((scope.tokens()?, scope.workspaces()?))
    })
    .await;
    let (tokens, workspaces) = match listed {
        Ok(listed) => listed,
        Err(response) => return response,
    };
    let (inside, outside): (Vec<_>, Vec<_>) = tokens
        .into_iter()
        .partition(|token| token.workspaces.contains(&current.slug));
    // Keys limited to another workspace can't join this one.
    let outside: Vec<_> = outside
        .into_iter()
        .filter(|token| token.limited_to.is_none())
        .collect();
    let (connected, commands) = match connected {
        Some((name, commands)) => (Some(name), commands),
        None => (None, Vec::new()),
    };
    page(
        status,
        AgentsPage {
            nav: "agents",
            can_sign_out: state.can_sign_out().await,
            live: state.live_count(),
            agents: agent_rows(inside, &workspaces, open),
            others: agent_rows(outside, &workspaces, ""),
            guests: current.guest_agents,
            shell,
            connected,
            commands,
            asking: asking || error.is_some(),
            error,
            rename_error,
        },
    )
}

// ---- Workspaces -----------------------------------------------------------

/// One choice chip on a workspace: a device or agent in it or not.
pub struct Chip {
    pub value: String,
    pub label: String,
    pub on: bool,
    /// An agent limited to this workspace: shown, not changeable here.
    pub locked: bool,
    /// A device switched off, or in a group switched off: dimmed, still
    /// assignable (it can't play right now).
    pub dimmed: bool,
}

pub struct WorkspaceCard {
    pub slug: String,
    pub name: String,
    pub is_default: bool,
    pub url: String,
    pub summary: String,
    pub devices: Vec<Chip>,
    /// Where agents play when they name no device or tag, in order.
    pub order: Vec<OrderRow>,
    /// Devices and tags not in the order yet, to add.
    pub order_choices: Vec<Choice>,
    pub agents: Vec<Chip>,
    pub guests: bool,
    pub keep_text: bool,
    pub retention: String,
    pub retention_choices: Vec<Choice>,
    /// Voice: the engine and voice it speaks with.
    pub engine: String,
    pub engine_choices: Vec<Choice>,
    pub voice: String,
    pub voice_choices: Vec<Choice>,
    /// Why it can't speak as chosen, if it can't.
    pub voice_note: Option<String>,
    /// Its engine installs more voices in Settings (Pocket TTS).
    pub more_voices: bool,
    /// Speech control: any text, and whether its length has a limit of
    /// its own (else the server's).
    pub allow_text: bool,
    pub limit_text: bool,
    pub maximum_characters: usize,
    pub boards: Vec<Chip>,
    /// Volumes in percent.
    pub default_volume: u32,
    pub minimum_volume: u32,
    pub maximum_volume: u32,
}

/// One entry of a workspace's default order.
pub struct OrderRow {
    /// A device's display name, or the tag.
    pub label: String,
    pub tag: bool,
    /// Its device is gone or out of the workspace, or no device here has
    /// the tag: passed over until that changes.
    pub missing: bool,
}

/// A default-order entry as the page sends it: `device:<ID>` or `tag:<tag>`.
fn order_entry(value: &str) -> Option<crate::devices::Selector> {
    use crate::devices::Selector;
    match value.split_once(':')? {
        ("device", name) => Some(Selector::Device(name.to_owned())),
        ("tag", tag) => Some(Selector::Tag(tag.to_owned())),
        _ => None,
    }
}

fn percent(gain: f64) -> u32 {
    (gain * 100.0).round().clamp(0.0, 100.0) as u32
}

/// The value the Engine select sends for the profile file's engine.
const PROFILE_ENGINE: &str = "profile";

/// Installed engines and their voices, for the Workspaces page.
/// An installed engine's slug and name, and its voices (or why not).
type EngineEntry = (
    &'static str,
    &'static str,
    Result<Vec<crate::engines::EngineVoiceChoice>, String>,
);

struct InstalledVoices(Vec<EngineEntry>);

impl InstalledVoices {
    async fn load() -> Self {
        let found = tokio::task::spawn_blocking(|| {
            crate::engines::MANIFEST
                .iter()
                .filter(|release| {
                    crate::engines::installed()
                        .and_then(|engines| engines.version(release.slug))
                        .is_some()
                })
                .map(|release| {
                    (
                        release.slug,
                        release.name,
                        crate::engines::voices(release.slug),
                    )
                })
                .collect()
        })
        .await
        .unwrap_or_default();
        Self(found)
    }

    /// The Voice group of a workspace that chose `chosen`.
    fn card(
        &self,
        chosen: Option<&crate::store::WorkspaceVoice>,
        os: &crate::mcp::OsDefault,
    ) -> (String, Vec<Choice>, String, Vec<Choice>, Option<String>) {
        let current = chosen.map_or(PROFILE_ENGINE, |voice| voice.engine.as_str());
        // What OS default speaks with; greyed out when it can't.
        let os_label = if os.available {
            format!("OS default · {}", os.name)
        } else {
            "OS default".to_owned()
        };
        let mut engines = vec![Choice {
            // Still chosen, it stays shown (a disabled choice shows blank).
            disabled: !os.available && current != PROFILE_ENGINE,
            value: PROFILE_ENGINE.into(),
            label: os_label.clone(),
            current: current == PROFILE_ENGINE,
        }];
        engines.extend(self.0.iter().map(|(slug, name, _)| Choice {
            disabled: false,
            value: (*slug).into(),
            label: (*name).into(),
            current: current == *slug,
        }));
        let Some(chosen) = chosen else {
            return (
                os_label,
                engines,
                String::new(),
                Vec::new(),
                voice_problem(None, os),
            );
        };
        let Some((_, name, voices)) = self.0.iter().find(|(slug, ..)| *slug == chosen.engine)
        else {
            let name = crate::engines::release(&chosen.engine)
                .map_or(chosen.engine.as_str(), |release| release.name);
            // Still chosen, it stays shown, or the picker would be blank.
            let mut engines = engines;
            engines.push(Choice {
                disabled: false,
                value: chosen.engine.clone(),
                label: name.into(),
                current: true,
            });
            return (
                name.into(),
                engines,
                chosen.voice.clone(),
                Vec::new(),
                voice_problem(Some(chosen), os),
            );
        };
        let mut note = voice_problem(Some(chosen), os);
        let voices = match voices {
            Ok(voices) => voices.as_slice(),
            Err(error) => {
                note.get_or_insert_with(|| error.clone());
                &[]
            }
        };
        let label = voices
            .iter()
            .find(|voice| voice.id == chosen.voice)
            .map_or(chosen.voice.clone(), |voice| voice.name.clone());
        let choices = voices
            .iter()
            .map(|voice| Choice {
                disabled: false,
                value: voice.id.clone(),
                label: voice.name.clone(),
                current: voice.id == chosen.voice,
            })
            .collect();
        ((*name).into(), engines, label, choices, note)
    }
}

/// "1 device", "3 devices": the message `key` for `count`.
fn plural(count: usize, key: &str) -> String {
    crate::t1(key, "count", count)
}

/// The old Workspaces page: its cards are in Settings now.
async fn workspaces() -> Response {
    back("/settings")
}

/// A workspace's `page` (`""`: Activity).
fn workspace_page(slug: &str, is_default: bool, page: &str) -> String {
    match (is_default, page.is_empty()) {
        (true, true) => "/activity".into(),
        (true, false) => format!("/{page}"),
        (false, true) => format!("/w/{slug}/activity"),
        (false, false) => format!("/w/{slug}/{page}"),
    }
}

/// Every workspace of `user` as its Settings card shows it, with what is
/// in it.
#[allow(clippy::result_large_err)] // as for `blocking`
async fn workspace_cards(
    state: &AppState,
    user: UserId,
    url: &str,
    rows: &[DeviceRow],
) -> Result<Vec<WorkspaceCard>, Response> {
    let loaded = blocking(&state.store, move |store| {
        let scope = store.user(user);
        let mut found = Vec::new();
        for workspace in scope.workspaces()? {
            let inside = scope.workspace_by_id(workspace.id)?;
            let policy = store.workspace_policy(workspace.id)?;
            found.push((
                workspace,
                inside.device_names()?,
                inside.agent_names()?,
                policy,
            ));
        }
        let boards: Vec<(String, String)> = scope
            .soundboards()?
            .into_iter()
            .map(|board| (board.slug, board.name))
            .collect();
        let stored: Vec<String> = scope
            .devices()?
            .into_iter()
            .map(|device| device.name)
            .collect();
        Ok((
            found,
            scope.tokens()?,
            stored,
            store.unavailable_slugs()?,
            boards,
        ))
    })
    .await;
    let (found, tokens, stored, _taken, boards) = loaded?;
    let groups = state.setup.server.devices().groups();
    let (computer_on, browsers_on) = (groups.this_computer(), groups.browsers());
    let base = url.trim_end_matches('/');
    let installed_voices = InstalledVoices::load().await;
    let os_default = state.setup.server.os_default();
    Ok(found
        .into_iter()
        .map(|(workspace, devices, agents, policy)| {
            // An output with no saved settings counts as in the default.
            let device_in = |row: &DeviceRow| {
                devices.contains(&row.name)
                    || (workspace.is_default && row.server && !stored.contains(&row.name))
            };
            let device_chips: Vec<Chip> = rows
                .iter()
                .map(|row| Chip {
                    value: row.name.clone(),
                    label: row.label.clone(),
                    on: device_in(row),
                    locked: false,
                    dimmed: row.status == Status::Off
                        || !if row.server { computer_on } else { browsers_on },
                })
                .collect();
            let order: Vec<OrderRow> = policy
                .default_order
                .iter()
                .map(|entry| match entry {
                    crate::devices::Selector::Device(name) => {
                        let row = rows.iter().find(|row| &row.name == name);
                        OrderRow {
                            label: row.map_or_else(|| name.clone(), |row| row.label.clone()),
                            tag: false,
                            missing: !row.is_some_and(device_in),
                        }
                    }
                    crate::devices::Selector::Tag(tag) => OrderRow {
                        label: tag.clone(),
                        tag: true,
                        missing: !rows
                            .iter()
                            .any(|row| device_in(row) && row.tags.contains(tag)),
                    },
                })
                .collect();
            let mut order_choices: Vec<Choice> = rows
                .iter()
                .filter(|row| {
                    device_in(row)
                        && !policy
                            .default_order
                            .contains(&crate::devices::Selector::Device(row.name.clone()))
                })
                .map(|row| Choice {
                    value: format!("device:{}", row.name),
                    label: row.label.clone(),
                    current: false,
                    disabled: false,
                })
                .collect();
            let mut tags: Vec<&String> = rows
                .iter()
                .filter(|row| device_in(row))
                .flat_map(|row| &row.tags)
                .filter(|tag| {
                    !policy
                        .default_order
                        .contains(&crate::devices::Selector::Tag((*tag).clone()))
                })
                .collect();
            tags.sort();
            tags.dedup();
            order_choices.extend(tags.into_iter().map(|tag| Choice {
                value: format!("tag:{tag}"),
                label: crate::t1("choice-tag", "tag", tag.clone()),
                current: false,
                disabled: false,
            }));
            if policy.default_order.len() >= crate::devices::MAXIMUM_ENTRIES {
                order_choices.clear();
            }
            let agent_chips: Vec<Chip> = tokens
                .iter()
                .filter(|token| {
                    token
                        .limited_to
                        .as_ref()
                        .is_none_or(|slug| *slug == workspace.slug)
                })
                .map(|token| Chip {
                    value: token.name.clone(),
                    label: token.name.clone(),
                    on: agents.contains(&token.name),
                    locked: token.limited_to.is_some(),
                    dimmed: false,
                })
                .collect();
            let devices_on = device_chips.iter().filter(|chip| chip.on).count();
            let agents_on = agent_chips.iter().filter(|chip| chip.on).count();
            let (engine, engine_choices, voice, voice_choices, voice_note) =
                installed_voices.card(workspace.voice.as_ref(), &os_default);
            WorkspaceCard {
                url: if workspace.is_default {
                    base.to_owned()
                } else {
                    format!("{base}/w/{}", workspace.slug)
                },
                summary: format!(
                    "{} · {} · {engine}",
                    plural(devices_on, "count-devices"),
                    plural(agents_on, "count-agents")
                ),
                slug: workspace.slug,
                name: workspace.name,
                is_default: workspace.is_default,
                devices: device_chips,
                order,
                order_choices,
                agents: agent_chips,
                guests: workspace.guest_agents,
                keep_text: workspace.history.keep_text,
                retention: retention_label(workspace.history.retention_seconds),
                retention_choices: RETENTION_CHOICES
                    .iter()
                    .map(|&seconds| Choice {
                        disabled: false,
                        value: seconds.to_string(),
                        label: retention_label(seconds),
                        current: seconds == workspace.history.retention_seconds,
                    })
                    .collect(),
                engine,
                engine_choices,
                voice,
                more_voices: workspace
                    .voice
                    .as_ref()
                    .is_some_and(|voice| voice.engine == "pocket-tts"),
                voice_choices,
                voice_note,
                allow_text: policy.allow_text,
                limit_text: policy.maximum_characters.is_some(),
                maximum_characters: policy
                    .maximum_characters
                    .map_or(state.setup.server.profile_maximum_characters(), |limit| {
                        limit as usize
                    }),
                boards: boards
                    .iter()
                    .map(|(slug, name)| Chip {
                        value: slug.clone(),
                        label: name.clone(),
                        on: policy.boards.contains(slug),
                        locked: false,
                        dimmed: false,
                    })
                    .collect(),
                default_volume: percent(state.setup.server.default_gain_in(&policy)),
                minimum_volume: percent(
                    policy
                        .minimum_gain
                        .unwrap_or(state.setup.server.profile_gains().0),
                ),
                maximum_volume: percent(
                    policy
                        .maximum_gain
                        .unwrap_or(state.setup.server.profile_gains().1),
                ),
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct PolicyForm {
    allow_text: Option<u8>,
    /// Limit text length: `1` gives the workspace a limit of its own
    /// (starting at the server's), `0` uses the server's.
    limit_text: Option<u8>,
    /// A soundboard chip: its slug and whether it's now on.
    board: Option<String>,
    on: Option<u8>,
    maximum_characters: Option<String>,
    default_volume: Option<u32>,
    minimum_volume: Option<u32>,
    maximum_volume: Option<u32>,
}

/// Workspaces › Speech control and volume. Each control
/// sends only its own fields; the rest stay as saved. Connected agents
/// are told their tools may have changed.
async fn workspace_policy(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(form): Form<PolicyForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/workspaces");
    let user = session.user.id;
    let actor = session.user.name.clone();
    // Back to the tab, or to the Settings card the change was made in.
    let page_for = if form.board.is_some() {
        "sounds"
    } else if form.default_volume.is_some()
        || form.minimum_volume.is_some()
        || form.maximum_volume.is_some()
    {
        "settings?open=voice"
    } else {
        "settings?open=speech-control"
    };
    let profile_default = state.setup.server.profile_gains().2;
    let server_limit = state.setup.server.profile_maximum_characters();
    let saved = blocking(&state.store, {
        let slug = slug.clone();
        move |store| {
            let scope = store.user(user);
            let workspace = scope.workspace(&slug)?;
            let found = scope
                .workspaces()?
                .into_iter()
                .find(|found| found.slug == slug)
                .ok_or_else(|| StoreError::NotFound("workspace".into()))?;
            let mut policy = store.workspace_policy(found.id)?;
            if let Some(on) = form.allow_text {
                policy.allow_text = on == 1;
            }
            match form.limit_text {
                Some(0) => policy.maximum_characters = None,
                Some(_) if policy.maximum_characters.is_none() => {
                    let limit = u32::try_from(server_limit).unwrap_or(u32::MAX);
                    policy.maximum_characters =
                        Some(limit.clamp(1, crate::mcp::WORKSPACE_TEXT_CEILING));
                }
                _ => {}
            }
            if let Some(board) = form.board {
                policy.boards.retain(|slug| *slug != board);
                if form.on == Some(1) {
                    policy.boards.push(board);
                }
            }
            if let Some(text) = form.maximum_characters {
                let limit: u32 = text
                    .trim()
                    .parse()
                    .map_err(|_| StoreError::Refused(crate::t("error-whole-number")))?;
                if limit == 0 || limit > crate::mcp::WORKSPACE_TEXT_CEILING {
                    return Err(StoreError::Refused(crate::t1(
                        "error-text-limit",
                        "maximum",
                        crate::mcp::WORKSPACE_TEXT_CEILING,
                    )));
                }
                policy.maximum_characters = Some(limit);
            }
            let gain = |volume: u32| f64::from(volume.min(100)) / 100.0;
            if let Some(volume) = form.minimum_volume {
                policy.minimum_gain = Some(gain(volume));
            }
            if let Some(volume) = form.maximum_volume {
                policy.maximum_gain = Some(gain(volume));
            }
            if let Some(volume) = form.default_volume {
                policy.default_gain = Some(gain(volume));
            }
            // Moving the range keeps the default inside it.
            let (low, high) = (
                policy.minimum_gain.unwrap_or(0.0),
                policy.maximum_gain.unwrap_or(1.0),
            );
            let default = policy.default_gain.unwrap_or(profile_default);
            if low <= high && !(low..=high).contains(&default) {
                policy.default_gain = Some(default.clamp(low, high));
            }
            workspace.set_policy(&policy, &actor)?;
            Ok(found.is_default)
        }
    })
    .await;
    match saved {
        Ok(is_default) => {
            state.setup.server.notify_tools_changed().await;
            back(&workspace_page(&slug, is_default, page_for))
        }
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct NewWorkspaceForm {
    name: String,
    /// Blank: made from the name.
    #[serde(default)]
    slug: String,
    /// The workspace it was made from (blank: the default), whose voice it
    /// starts with.
    #[serde(default)]
    from: String,
}

async fn create_workspace(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<NewWorkspaceForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/workspaces");
    let user = session.user.id;
    let actor = session.user.name.clone();
    let os = state.setup.server.os_default();
    let created = tokio::task::spawn_blocking({
        let store = state.store.clone();
        move || {
            let scope = store.user(user);
            let slug = match form.slug.trim() {
                "" => scope.suggest_slug(&form.name)?,
                typed => typed.to_owned(),
            };
            let source = scope
                .workspaces()?
                .into_iter()
                .find(|workspace| {
                    if form.from.is_empty() {
                        workspace.is_default
                    } else {
                        workspace.slug == form.from
                    }
                })
                .and_then(|workspace| workspace.voice);
            let workspace = scope.create_workspace(&form.name, &slug, &actor)?;
            if let Some(voice) = starting_voice(source, &os) {
                scope
                    .workspace(&workspace.slug)?
                    .set_voice(Some(&voice), &actor)?;
            }
            Ok::<_, StoreError>(workspace)
        }
    })
    .await;
    match created {
        Ok(Ok(workspace)) => back(&workspace_page(&workspace.slug, false, "settings")),
        Ok(Err(StoreError::AlreadyExists(_))) => back("/settings?new=exists"),
        Ok(Err(StoreError::InvalidSlug(_))) => back("/settings?new=id"),
        Ok(Err(StoreError::InvalidLabel)) => back("/settings?new=name"),
        _ => back("/settings?new=other"),
    }
}

#[derive(Deserialize, Default)]
struct WorkspaceChange {
    /// Rename: the new display name.
    #[serde(default)]
    name: String,
    /// Switches and chips: `1` on, else off.
    #[serde(default)]
    on: String,
    /// A device or agent to put in or take out.
    #[serde(default)]
    item: String,
    /// History: keep speech text (`1`/`0`) and for how long (seconds).
    #[serde(default)]
    keep_text: Option<String>,
    #[serde(default)]
    retention: Option<i64>,
    /// Voice: an installed engine's slug, or `profile`.
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    voice: Option<String>,
    /// Default order: an entry to add (`device:<ID>` or `tag:<tag>`), or
    /// an entry's position and `up`, `down` or `remove`.
    #[serde(default)]
    add: Option<String>,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    step: Option<String>,
    /// Default order, dragged: every device's ID in the new order,
    /// comma-separated.
    #[serde(default)]
    devices: Option<String>,
}

/// What stops a workspace's voice from speaking, if anything: the OS
/// default that can't, an engine that isn't installed, or one that isn't
/// set up yet.
fn voice_problem(
    voice: Option<&crate::store::WorkspaceVoice>,
    os: &crate::mcp::OsDefault,
) -> Option<String> {
    let Some(voice) = voice else {
        return (!os.available).then(|| crate::t("error-os-cant-speak"));
    };
    let installed = crate::engines::installed()
        .and_then(|engines| engines.version(&voice.engine))
        .is_some();
    if !installed {
        let name = crate::engines::release(&voice.engine)
            .map_or(voice.engine.as_str(), |release| release.name);
        return Some(crate::t1(
            "error-engine-not-installed",
            "engine",
            name.to_owned(),
        ));
    }
    crate::engines::engine_voice(voice, &crate::engines::settings()).err()
}

/// A new workspace's voice: the one of the workspace it was made from, if
/// that can speak; else an installed engine's default voice; else the
/// source's all the same (its Voice card says what's wrong).
fn starting_voice(
    source: Option<crate::store::WorkspaceVoice>,
    os: &crate::mcp::OsDefault,
) -> Option<crate::store::WorkspaceVoice> {
    if voice_problem(source.as_ref(), os).is_none() {
        return source;
    }
    crate::engines::MANIFEST
        .iter()
        .filter_map(|release| chosen_voice(release.slug, None).ok())
        .find(|voice| voice_problem(Some(voice), os).is_none())
        .or(source)
}

/// Give `engine`'s default voice to the user's workspaces that speak with
/// the OS default.
fn use_new_engine(store: &crate::store::Store, user: UserId, engine: &str, actor: &str) {
    let Ok(voice) = chosen_voice(engine, None) else {
        return;
    };
    let user = store.user(user);
    let Ok(workspaces) = user.workspaces() else {
        return;
    };
    for workspace in workspaces
        .iter()
        .filter(|workspace| workspace.voice.is_none())
    {
        if let Err(error) = user
            .workspace(&workspace.slug)
            .and_then(|handle| handle.set_voice(Some(&voice), actor))
        {
            tracing::warn!(workspace = workspace.slug, %error, "couldn't switch to the new engine");
        }
    }
}

/// An installed engine and one of its voices; without a voice, the
/// engine's default one.
fn chosen_voice(
    engine: &str,
    voice: Option<String>,
) -> Result<crate::store::WorkspaceVoice, String> {
    let installed = crate::engines::installed()
        .and_then(|engines| engines.version(engine))
        .is_some();
    if !installed {
        return Err(crate::t1(
            "error-engine-not-installed",
            "engine",
            engine.to_owned(),
        ));
    }
    let voices = crate::engines::voices(engine)?;
    let voice = match voice {
        Some(voice) if voices.iter().any(|offered| offered.id == voice) => voice,
        Some(_) => return Err(crate::t("error-voice-not-offered")),
        None => crate::engines::default_voice(engine, &voices)
            .ok_or_else(|| crate::t("error-no-voices"))?,
    };
    Ok(crate::store::WorkspaceVoice {
        engine: engine.to_owned(),
        voice,
    })
}

/// A workspace's Play test: a sentence on its devices, in its voice.
async fn workspace_test(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/workspaces");
    let user = session.user.id;
    let target = slug.clone();
    let workspace = match blocking(&state.store, move |store| {
        Ok(store.user(user).workspace(&target)?.id())
    })
    .await
    {
        Ok(id) => id,
        Err(response) => return response,
    };
    let ids = state
        .setup
        .server
        .speak_from_web("Hello from Agent Speak.", Some((user, workspace)))
        .await;
    if !headers.contains_key("hx-request") {
        return back("/settings");
    }
    let labels = state.device_labels(user).await;
    let devices: Vec<String> = ids
        .iter()
        .map(|id| labels.get(id).cloned().unwrap_or_else(|| id.clone()))
        .collect();
    page(
        StatusCode::OK,
        TestResult {
            devices: devices.join(", "),
        },
    )
}

async fn change_workspace(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((slug, action)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<WorkspaceChange>,
) -> Response {
    let session = signed_in!(state, client, headers, "/workspaces");
    let user = session.user.id;
    let actor = session.user.name.clone();
    let on = form.on == "1";
    // An output with no saved settings has no row to assign yet: save its
    // current settings first (it then starts out in the default).
    if action == "device"
        && let Err(response) = state.save_unsaved_outputs(user).await
    {
        return response;
    }
    let target = slug.clone();
    let activity = state.setup.server.activity().clone();
    let os_default_available = state.setup.server.os_default().available;
    let page_for = match action.as_str() {
        "device" | "order" => "devices",
        "agent" | "guests" => "agents",
        "voice" => "settings?open=voice",
        "history" => "settings?open=history",
        _ => "settings?open=general",
    };
    let deleting = action == "delete";
    let result = blocking(&state.store, move |store| {
        let workspace = store.user(user).workspace(&target)?;
        let is_default = workspace.info()?.is_default;
        let done = match action.as_str() {
            "history" => {
                let mut history = workspace.info()?.history;
                if let Some(keep) = &form.keep_text {
                    history.keep_text = keep == "1";
                }
                if let Some(seconds) = form.retention
                    && RETENTION_CHOICES.contains(&seconds)
                {
                    history.retention_seconds = seconds;
                }
                workspace.set_history(history, &actor)?;
                activity.set_policy(workspace.id().get(), history);
                Ok(())
            }
            "voice" => {
                let chosen = match (form.engine.as_deref(), form.voice) {
                    (Some(PROFILE_ENGINE), _) if !os_default_available => {
                        return Err(StoreError::Refused(crate::t("error-os-cant-speak")));
                    }
                    (Some(PROFILE_ENGINE), _) => None,
                    (Some(engine), voice) => {
                        Some(chosen_voice(engine, voice).map_err(StoreError::Refused)?)
                    }
                    (None, Some(voice)) => {
                        let engine = workspace
                            .info()?
                            .voice
                            .ok_or_else(|| StoreError::Refused(crate::t("error-choose-engine")))?
                            .engine;
                        Some(chosen_voice(&engine, Some(voice)).map_err(StoreError::Refused)?)
                    }
                    (None, None) => return Err(StoreError::NotFound("voice".into())),
                };
                workspace.set_voice(chosen.as_ref(), &actor)
            }
            "rename" => workspace.rename(&form.name, &actor),
            "default" => workspace.make_default(&actor),
            "delete" => workspace.delete(&actor),
            "guests" => workspace.set_guest_agents(on, &actor),
            "device" => {
                // A device joins at the end of the workspace's order and
                // leaves it with the workspace.
                workspace.set_device(&form.item, on, &actor)?;
                let mut order = store.workspace_policy(workspace.id())?.default_order;
                let entry = crate::devices::Selector::Device(form.item.clone());
                order.retain(|saved| *saved != entry);
                if on {
                    order.push(entry);
                }
                order.truncate(crate::devices::MAXIMUM_ENTRIES);
                workspace.set_default_order(&order, &actor)
            }
            "agent" => workspace.set_agent(&form.item, on, &actor),
            "order" => {
                let mut order = store.workspace_policy(workspace.id())?.default_order;
                if let Some(devices) = form.devices.as_deref() {
                    // Dragged into a new order: these devices, then the
                    // tags saved before.
                    let mut arranged: Vec<crate::devices::Selector> = devices
                        .split(',')
                        .filter(|name| !name.is_empty())
                        .map(|name| crate::devices::Selector::Device(name.to_owned()))
                        .collect();
                    arranged.extend(
                        order
                            .into_iter()
                            .filter(|entry| matches!(entry, crate::devices::Selector::Tag(_))),
                    );
                    arranged.truncate(crate::devices::MAXIMUM_ENTRIES);
                    order = arranged;
                } else if let Some(added) = form.add.as_deref().filter(|value| !value.is_empty()) {
                    let entry = order_entry(added)
                        .ok_or_else(|| StoreError::NotFound("device or tag".into()))?;
                    if !order.contains(&entry) {
                        order.push(entry);
                    }
                } else if let (Some(index), Some(step)) = (form.index, form.step.as_deref())
                    && index < order.len()
                {
                    match step {
                        "up" if index > 0 => order.swap(index, index - 1),
                        "down" if index + 1 < order.len() => order.swap(index, index + 1),
                        "remove" => {
                            order.remove(index);
                        }
                        _ => {}
                    }
                }
                workspace.set_default_order(&order, &actor)
            }
            _ => Err(StoreError::NotFound(format!("action `{action}`"))),
        };
        done.map(|()| is_default)
    })
    .await;
    match result {
        Ok(_) if deleting => back("/settings"),
        Ok(is_default) => back(&workspace_page(&slug, is_default, page_for)),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct AgentsQuery {
    /// `1`: open the Connect agent pop-up (the setup guide's "With a key").
    #[serde(default)]
    connect: String,
    /// An agent's pop-up to open, and a refused rename's reason.
    #[serde(default)]
    open: String,
    #[serde(default)]
    error: String,
}

/// Whether `row`'s group (this computer's outputs, or browsers) is on.
fn group_on(row: &DeviceRow, groups: &crate::devices::DeviceGroups) -> bool {
    if row.server {
        groups.this_computer()
    } else {
        groups.browsers()
    }
}

/// What a refused agent rename's `error` code means.
fn agent_error(code: &str) -> Option<String> {
    match code {
        "" => None,
        "exists" => Some(crate::t("error-agent-exists")),
        _ => Some(crate::t("error-name-length")),
    }
}

async fn agents(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    Query(query): Query<AgentsQuery>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    agents_page(
        &state,
        session.user.id,
        scope.as_deref(),
        None,
        None,
        query.connect == "1",
        &query.open,
        agent_error(&query.error),
    )
    .await
}

#[derive(Deserialize)]
struct ConnectForm {
    name: String,
    /// "Only this workspace" ticked: `1`.
    #[serde(default)]
    limit: String,
}

/// Connect agent: a new key, in the workspace the address names (only
/// there, when limited). The command with the key is shown once.
async fn connect_agent(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
    Form(form): Form<ConnectForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    let user = session.user.id;
    let name = form.name.trim().to_owned();
    let actor = session.user.name.clone();
    let (_, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let limited_to = (form.limit == "1").then(|| current.slug.clone());
    let created = blocking(&state.store, {
        let (name, limited_to, current) = (name.clone(), limited_to.clone(), current.clone());
        move |store| {
            let scope = store.user(user);
            let secret = scope.create_token(&name, limited_to.as_deref(), &actor)?;
            // A new key starts in the default; this workspace's instead.
            if limited_to.is_none() && !current.is_default {
                scope
                    .workspace(&current.slug)?
                    .set_agent(&name, true, &actor)?;
                scope.default_workspace()?.set_agent(&name, false, &actor)?;
            }
            Ok(secret)
        }
    })
    .await;
    let secret = match created {
        Ok(secret) => secret,
        Err(_) => {
            let message = if crate::store::clean_label(&name).is_ok() {
                crate::t1("error-agent-named-exists", "name", name.clone())
            } else {
                crate::t("error-name-length")
            };
            return agents_page(
                &state,
                user,
                scope.as_deref(),
                None,
                Some(message),
                true,
                "",
                None,
            )
            .await;
        }
    };
    // The command names the workspace's address.
    let url = if current.is_default {
        mcp_url(&headers, &client)
    } else {
        format!("{}/w/{}", mcp_url(&headers, &client), current.slug)
    };
    let commands = connect_commands(&url, Some(secret.expose()));
    let mut response = agents_page(
        &state,
        user,
        scope.as_deref(),
        Some((name, commands)),
        None,
        false,
        "",
        None,
    )
    .await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

#[derive(Deserialize)]
struct RenameForm {
    name: String,
    /// `settings`: back to Settings, else the Agents tab.
    #[serde(default)]
    from: String,
}

/// The page an agent change came from.
fn agents_back(from: &str) -> &'static str {
    if from == "settings" {
        "/settings"
    } else {
        "/agents"
    }
}

async fn rename_agent(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RenameForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    let user = session.user.id;
    let actor = session.user.name.clone();
    let page = agents_back(&form.from);
    let new_name = form.name.trim().to_owned();
    if new_name == name {
        return back(page);
    }
    let renamed = {
        let (name, new_name) = (name.clone(), new_name.clone());
        let store = state.store.clone();
        tokio::task::spawn_blocking(move || store.user(user).rename_token(&name, &new_name, &actor))
            .await
            .unwrap_or_else(|_| Err(StoreError::InvalidLabel))
    };
    match renamed {
        Ok(()) => back(&format!("{page}?open={}", anchor("agent", &new_name))),
        Err(error) => {
            let code = match error {
                StoreError::AlreadyExists(_) => "exists",
                _ => "name",
            };
            back(&format!(
                "{page}?open={}&error={code}",
                anchor("agent", &name)
            ))
        }
    }
}

#[derive(Deserialize)]
struct FromForm {
    #[serde(default)]
    from: String,
}

async fn remove_agent(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<FromForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    let user = session.user.id;
    let actor = session.user.name.clone();
    match blocking(&state.store, move |store| {
        store.user(user).revoke_token(&name, &actor)
    })
    .await
    {
        Ok(()) => back(agents_back(&form.from)),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
struct SwitchForm {
    on: String,
    /// The setup guide's "Without a key" comes back to Activity, showing
    /// the commands for an agent without a key.
    #[serde(default)]
    from: String,
}

async fn set_guests(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<SwitchForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/agents");
    let user = session.user.id;
    let actor = session.user.name.clone();
    let on = form.on == "1";
    match blocking(&state.store, move |store| {
        store
            .user(user)
            .default_workspace()?
            .set_guest_agents(on, &actor)
    })
    .await
    {
        Ok(()) if form.from == "setup" => back("/activity?connect=keyless"),
        Ok(()) => back("/agents#guests"),
        Err(response) => response,
    }
}

// ---- Settings -------------------------------------------------------------

pub struct Address {
    pub address: String,
    pub protocol: &'static str,
}

pub struct Choice {
    pub value: String,
    pub label: String,
    pub current: bool,
    /// Shown greyed out, not choosable (OS default when unavailable).
    pub disabled: bool,
}

pub struct AuditRow {
    pub at: i64,
    pub text: String,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    open: String,
    /// The current workspace's cards.
    workspace: WorkspaceCard,
    /// Global: every device, agent and soundboard, with the workspaces
    /// each is in.
    devices: Vec<DeviceRow>,
    this_computer_on: bool,
    browsers_on: bool,
    hidden_devices: usize,
    agents: Vec<AgentRow>,
    boards: Vec<BoardCard>,
    /// Refusals for the open pop-up: a device's, an agent's, a board's.
    device_error: Option<String>,
    agent_error: Option<String>,
    board_error: Option<String>,
    creating_board: bool,
    upload_note: String,
    /// Connect agent opens here without a refusal (it answers on Agents).
    no_error: Option<String>,
    engines: EnginesFold,
    account: AccountFold,
    server: ServerFold,
    addresses: Vec<Address>,
    audio: String,
    proxies: Vec<String>,
    log: Vec<AuditRow>,
    version: &'static str,
    running_for: String,
}

impl SettingsPage {
    pub fn is_open(&self, section: &str) -> bool {
        self.open == section
    }

    pub fn speech_summary(&self) -> String {
        let card = &self.workspace;
        if !card.allow_text {
            crate::t("speech-boards-only")
        } else if card.limit_text {
            crate::t1("speech-text-up-to", "count", card.maximum_characters)
        } else {
            crate::t("speech-any-text")
        }
    }

    pub fn voice_summary(&self) -> String {
        if self.workspace.voice_note.is_some() {
            return format!(
                "{} · {}",
                self.workspace.engine,
                crate::t("voice-cant-speak")
            );
        }
        format!(
            "{} · {}%",
            self.workspace.engine, self.workspace.default_volume
        )
    }

    pub fn history_summary(&self) -> String {
        if self.workspace.keep_text {
            crate::t1("history-kept", "time", self.workspace.retention.clone())
        } else {
            crate::t("history-not-kept")
        }
    }

    pub fn devices_summary(&self) -> String {
        plural(self.devices.len() - self.hidden_devices, "count-devices")
    }

    pub fn agents_summary(&self) -> String {
        plural(self.agents.len(), "count-agent-keys")
    }

    pub fn boards_summary(&self) -> String {
        plural(self.boards.len(), "count-boards")
    }

    pub fn network_summary(&self) -> String {
        let count = self.addresses.len();
        let mut protocols: Vec<&str> = self
            .addresses
            .iter()
            .map(|address| address.protocol)
            .collect();
        protocols.dedup();
        format!(
            "{} · {}",
            plural(count, "count-addresses"),
            protocols.join(", ")
        )
    }
}

/// Each address the web UI can be opened at, with its protocol. A
/// wildcard listener lists this machine's interface addresses.
fn reachable(bound: &[SocketAddr]) -> Vec<Address> {
    let mut found: Vec<SocketAddr> = Vec::new();
    for address in bound {
        if address.ip().is_unspecified() {
            let mut ips: Vec<IpAddr> = if_addrs::get_if_addrs()
                .unwrap_or_default()
                .into_iter()
                .map(|interface| interface.ip())
                .filter(|ip| match ip {
                    IpAddr::V4(_) => address.is_ipv4(),
                    // Link-local addresses need a zone; leave them out.
                    IpAddr::V6(v6) => address.is_ipv6() && (v6.segments()[0] & 0xffc0) != 0xfe80,
                })
                .collect();
            ips.sort_by_key(|ip| (!ip.is_loopback(), *ip));
            ips.dedup();
            found.extend(
                ips.into_iter()
                    .map(|ip| SocketAddr::new(ip, address.port())),
            );
        } else {
            found.push(*address);
        }
    }
    found.dedup();
    found
        .into_iter()
        .map(|address| Address {
            address: format!("http://{address}"),
            protocol: "HTTP",
        })
        .collect()
}

fn audit_text(entry: &AuditEntry) -> String {
    let detail = entry.detail.as_str();
    match entry.action.as_str() {
        "user.create" => crate::t("log-user-create"),
        "password.set" => crate::t("log-password-set"),
        "password.clear" => crate::t("log-password-clear"),
        "session.start" => crate::t("log-session-start"),
        "session.end" => crate::t("log-session-end"),
        "device.add" => crate::t1("log-device-add", "detail", detail.to_owned()),
        "device.remove" => crate::t1("log-device-remove", "detail", detail.to_owned()),
        "device.rename" => match detail.split_once(" -> ") {
            Some((old, new)) => crate::t2(
                "log-device-rename",
                "old",
                old.to_owned(),
                "new",
                new.to_owned(),
            ),
            None => crate::t1("log-device-label", "detail", detail.to_owned()),
        },
        "device.tags" => crate::t1("log-device-tags", "detail", detail.to_owned()),
        "device.label" => crate::t1("log-device-label", "detail", detail.to_owned()),
        "device.on" => crate::t1("log-device-on", "detail", detail.to_owned()),
        "device.off" => crate::t1("log-device-off", "detail", detail.to_owned()),
        "output.save" => crate::t1("log-output-save", "detail", detail.to_owned()),
        "token.create" => crate::t1("log-token-create", "detail", detail.to_owned()),
        "token.revoke" => crate::t1("log-token-revoke", "detail", detail.to_owned()),
        "token.rename" => crate::t1("log-token-rename", "detail", detail.to_owned()),
        "guest.enable" => crate::t("log-guest-enable"),
        "guest.disable" => crate::t("log-guest-disable"),
        "reach.set" => crate::t1("log-reach-set", "detail", detail.to_owned()),
        "workspace.create" => crate::t1("log-workspace-create", "detail", detail.to_owned()),
        "workspace.rename" => crate::t1("log-workspace-rename", "detail", detail.to_owned()),
        "workspace.default" => crate::t("log-workspace-default"),
        "workspace.delete" => crate::t1("log-workspace-delete", "detail", detail.to_owned()),
        "workspace.device.add" => {
            crate::t1("log-workspace-device-add", "detail", detail.to_owned())
        }
        "workspace.device.remove" => {
            crate::t1("log-workspace-device-remove", "detail", detail.to_owned())
        }
        "workspace.agent.add" => crate::t1("log-workspace-agent-add", "detail", detail.to_owned()),
        "workspace.agent.remove" => {
            crate::t1("log-workspace-agent-remove", "detail", detail.to_owned())
        }
        "workspace.history" => crate::t("log-workspace-history"),
        "workspace.voice" if detail == "profile" => crate::t("log-workspace-voice-profile"),
        "workspace.voice" => crate::t1("log-workspace-voice", "detail", detail.to_owned()),
        "workspace.default_order" if detail == "none" => {
            crate::t("log-workspace-default-order-none")
        }
        "workspace.default_order" => {
            crate::t1("log-workspace-default-order", "detail", detail.to_owned())
        }
        "workspace.policy" => crate::t("log-workspace-policy"),
        "device.playback" => crate::t1("log-device-playback", "detail", detail.to_owned()),
        "settings.change" => crate::t1("log-settings-change", "detail", detail.to_owned()),
        "soundboard.create" => crate::t1("log-soundboard-create", "detail", detail.to_owned()),
        "soundboard.rename" => crate::t1("log-soundboard-rename", "detail", detail.to_owned()),
        "soundboard.delete" => crate::t1("log-soundboard-delete", "detail", detail.to_owned()),
        "soundboard.edit" => crate::t1("log-soundboard-edit", "detail", detail.to_owned()),
        "soundboard.item.add" => crate::t1("log-soundboard-item-add", "detail", detail.to_owned()),
        "soundboard.item.edit" => {
            crate::t1("log-soundboard-item-edit", "detail", detail.to_owned())
        }
        "soundboard.item.remove" => {
            crate::t1("log-soundboard-item-remove", "detail", detail.to_owned())
        }
        "engine.install" => crate::t1("log-engine-install", "detail", detail.to_owned()),
        "engine.install.failed" => {
            crate::t1("log-engine-install-failed", "detail", detail.to_owned())
        }
        "engine.remove" => crate::t1("log-engine-remove", "detail", detail.to_owned()),
        "engine.endpoint" => crate::t1("log-engine-endpoint", "detail", detail.to_owned()),
        "engine.setup" => crate::t1("log-engine-setup", "detail", detail.to_owned()),
        "session.revoke" => crate::t1("log-session-revoke", "detail", detail.to_owned()),
        "engine.voice.remove" => crate::t1("log-engine-voice-remove", "detail", detail.to_owned()),
        "engine.setup.failed" => crate::t1("log-engine-setup-failed", "detail", detail.to_owned()),
        "engine.setup.stopped" => {
            crate::t1("log-engine-setup-stopped", "detail", detail.to_owned())
        }
        other if detail.is_empty() => other.to_owned(),
        other => format!("{other} {detail}"),
    }
}

// ---- Engines -------------------------

/// An install or update running, or one that ended with an error.
#[derive(Clone, Debug)]
pub struct EngineJob {
    /// Pocket TTS setup: `done` and `total` count downloads, not bytes.
    pub setup: bool,
    pub updating: bool,
    pub version: &'static str,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    /// Set by Stop: the setup ends its download and keeps what finished.
    pub stop: Arc<std::sync::atomic::AtomicBool>,
}

pub struct EngineRow {
    pub slug: &'static str,
    pub name: &'static str,
    /// "0.3.0", "Not installed · 4 MB" or "Not built for this computer".
    pub detail: String,
    pub installed: bool,
    pub can_install: bool,
    pub can_update: bool,
    /// The workspaces speaking with it (chosen, or through OS default):
    /// it can't be removed until they switch.
    pub users: Vec<String>,
    /// The Remove pop-up is open.
    pub confirm_remove: bool,
    /// Has server-wide settings (the OpenAI-compatible endpoint): Edit.
    pub editable: bool,
    /// The Edit form is open, with what's saved and any complaint.
    pub editing: Option<EndpointForm>,
    /// Pocket TTS's Set up form is open.
    pub setup: Option<PocketForm>,
    /// "Edit", or Pocket TTS's "Set up" / "Voices".
    pub edit_label: String,
    /// Running: the progress line and percentage.
    pub progress: Option<(String, u64)>,
    /// Pocket TTS's download is running and may be stopped.
    pub can_stop: bool,
    pub error: Option<String>,
}

/// Which engine form Settings › Engines shows open.
pub enum EngineEdit {
    Endpoint(EndpointForm),
    /// Pocket TTS's Set up, with any complaint.
    Pocket(Option<String>),
    /// The Remove pop-up for this engine.
    Remove(&'static str),
}

/// Settings › Engines › Pocket TTS › Set up: the model (gated on Hugging
/// Face) and the curated voices, each with its license.
pub struct PocketForm {
    pub needs_model: bool,
    pub model_size: String,
    pub agreement: &'static str,
    pub token_saved: bool,
    pub voices: Vec<PocketVoiceRow>,
    pub error: Option<String>,
}

pub struct PocketVoiceRow {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub license: String,
    pub license_url: String,
    pub size: String,
    /// Workspaces speaking with it: it can't be removed until they switch.
    pub users: Vec<String>,
}

/// `candidate` is a later version than `installed` (dotted numbers). A
/// newer dev build installed by hand isn't "updated" back.
fn newer_version(candidate: &str, installed: &str) -> bool {
    let parts = |version: &str| -> Vec<u64> {
        version
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    parts(candidate) > parts(installed)
}

/// A license as people know it.
fn license_label(id: &str) -> String {
    match id {
        "cc0-1.0" => "CC0".into(),
        "cc-by-4.0" => "CC BY 4.0".into(),
        "cc-by-nc-4.0" => "CC BY-NC 4.0".into(),
        "user-provided-reference" => crate::t("license-your-recording"),
        other => other.into(),
    }
}

/// Settings › Engines › OpenAI-compatible › Edit.
pub struct EndpointForm {
    pub base_url: String,
    pub model: String,
    /// A key is saved: the field may stay blank to keep it.
    pub has_key: bool,
    pub error: Option<String>,
}

pub struct EnginesFold {
    pub rows: Vec<EngineRow>,
    pub summary: String,
    /// A job is running: the fold refreshes itself.
    pub busy: bool,
}

#[derive(Template)]
#[template(path = "fragments/engines.html")]
struct EnginesFragment {
    engines: EnginesFold,
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000).max(1))
}

impl AppState {
    /// Settings › Engines; `editing`: the open Edit form, if any.
    async fn engines_fold(&self, edit: Option<EngineEdit>) -> EnginesFold {
        let (mut editing, pocket_edit, removing) = match edit {
            Some(EngineEdit::Endpoint(form)) => (Some(form), None, None),
            Some(EngineEdit::Pocket(error)) => (None, Some(error), None),
            Some(EngineEdit::Remove(slug)) => (None, None, Some(slug)),
            None => (None, None, None),
        };
        let installed = crate::engines::installed();
        let pocket_busy = self
            .engine_jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get("pocket-tts")
            .is_some_and(|job| job.error.is_none());
        // Its model and voices, from its catalogs (cached until changed).
        let pocket = match installed.and_then(|engines| engines.version("pocket-tts")) {
            Some(_) if !pocket_busy => tokio::task::spawn_blocking(crate::engines::pocket_status)
                .await
                .ok()
                .and_then(Result::ok),
            _ => None,
        };
        // Who speaks with each engine, and with each Pocket TTS voice.
        let os = self.setup.server.os_default();
        let os_engine = os.engine.clone().filter(|_| os.available);
        // The profile's engine, when it speaks from this computer's PATH
        // rather than from an install here (profiles name `utterpipe-<slug>`).
        let os_slug: Option<String> = os_engine.as_deref().map(|engine| {
            engine
                .strip_prefix("utterpipe-")
                .unwrap_or(engine)
                .to_owned()
        });
        let voice_ids: Vec<String> = pocket
            .as_ref()
            .map(|status| {
                status
                    .voices
                    .iter()
                    .filter(|v| v.installed)
                    .map(|v| v.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let speaking = os_slug.clone();
        let (users, voice_users) = blocking(&self.store, move |store| {
            let mut users = HashMap::new();
            for release in crate::engines::MANIFEST {
                let os_default = speaking.as_deref() == Some(release.slug);
                users.insert(
                    release.slug,
                    store.workspaces_using(release.slug, None, os_default)?,
                );
            }
            let mut voice_users = HashMap::new();
            for id in voice_ids {
                let names = store.workspaces_using("pocket-tts", Some(&id), false)?;
                voice_users.insert(id, names);
            }
            Ok((users, voice_users))
        })
        .await
        .unwrap_or_default();
        let endpoint = crate::engines::settings().openai;
        let jobs = self
            .engine_jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let rows: Vec<EngineRow> = crate::engines::MANIFEST
            .iter()
            .map(|release| {
                let version = installed.and_then(|engines| engines.version(release.slug));
                let asset = release.asset();
                let job = jobs.get(release.slug);
                let running = job.filter(|job| job.error.is_none());
                EngineRow {
                    slug: release.slug,
                    name: release.name,
                    detail: match (&version, asset) {
                        (Some(version), _) if release.slug == "openai-http" => match &endpoint {
                            Some(endpoint) => {
                                format!("{version} · {} · {}", endpoint.host(), endpoint.model)
                            }
                            None => format!("{version} · {}", crate::t("engine-no-endpoint")),
                        },
                        (Some(version), _) if release.slug == "pocket-tts" => match &pocket {
                            Some(status) if status.model_installed => format!(
                                "{version} · {}",
                                plural(
                                    status.voices.iter().filter(|voice| voice.installed).count(),
                                    "count-voices"
                                )
                            ),
                            Some(_) => format!("{version} · {}", crate::t("engine-no-model")),
                            None => version.clone(),
                        },
                        (Some(version), _) => version.clone(),
                        (None, _) if os_slug.as_deref() == Some(release.slug) => {
                            crate::t("engine-on-computer")
                        }
                        (None, Some(asset)) => {
                            format!(
                                "{} · {}",
                                crate::t("engine-not-installed"),
                                megabytes(asset.size)
                            )
                        }
                        (None, None) => crate::t("engine-not-built"),
                    },
                    installed: version.is_some(),
                    can_install: installed.is_some() && asset.is_some() && running.is_none(),
                    can_update: asset.is_some()
                        && running.is_none()
                        && version
                            .as_deref()
                            .is_some_and(|version| newer_version(release.version, version)),
                    users: users.get(release.slug).cloned().unwrap_or_default(),
                    confirm_remove: version.is_some() && removing == Some(release.slug),
                    editable: version.is_some()
                        && running.is_none()
                        && (release.slug == "openai-http"
                            || (release.slug == "pocket-tts" && pocket.is_some())),
                    editing: (release.slug == "openai-http")
                        .then(|| editing.take())
                        .flatten(),
                    edit_label: match &pocket {
                        Some(status) if release.slug == "pocket-tts" && status.model_installed => {
                            crate::t("voices")
                        }
                        Some(_) if release.slug == "pocket-tts" => crate::t("set-up"),
                        _ => crate::t("edit"),
                    },
                    setup: match (&pocket, &pocket_edit) {
                        (Some(status), Some(error))
                            if release.slug == "pocket-tts" && running.is_none() =>
                        {
                            Some(PocketForm {
                                needs_model: !status.model_installed,
                                model_size: megabytes(status.model_bytes),
                                agreement: crate::engines::POCKET_TTS_AGREEMENT,
                                token_saved: crate::engines::settings().pocket.is_some(),
                                voices: status
                                    .voices
                                    .iter()
                                    .map(|voice| PocketVoiceRow {
                                        id: voice.id.clone(),
                                        name: voice.name.clone(),
                                        installed: voice.installed,
                                        license: license_label(&voice.license_id),
                                        license_url: voice.license_url.clone(),
                                        size: megabytes(voice.bytes),
                                        users: voice_users
                                            .get(&voice.id)
                                            .cloned()
                                            .unwrap_or_default(),
                                    })
                                    .collect(),
                                error: error.clone(),
                            })
                        }
                        _ => None,
                    },
                    can_stop: running.is_some_and(|job| {
                        job.setup && !job.stop.load(std::sync::atomic::Ordering::Relaxed)
                    }),
                    progress: running.map(|job| {
                        if job.setup {
                            let text = if job.stop.load(std::sync::atomic::Ordering::Relaxed) {
                                crate::t("job-stopping")
                            } else if job.done == 0 {
                                crate::t("job-downloading")
                            } else {
                                crate::t2(
                                    "job-downloading-count",
                                    "done",
                                    job.done,
                                    "total",
                                    job.total,
                                )
                            };
                            return (text, (job.done * 100).checked_div(job.total).unwrap_or(0));
                        }
                        let verb = crate::t1(
                            if job.updating {
                                "job-updating"
                            } else {
                                "job-installing"
                            },
                            "version",
                            job.version,
                        );
                        let text = if job.done < job.total {
                            format!(
                                "{verb} · {}",
                                crate::t2(
                                    "job-of",
                                    "done",
                                    megabytes(job.done),
                                    "total",
                                    megabytes(job.total)
                                )
                            )
                        } else {
                            format!("{verb} · {}", crate::t("job-checking"))
                        };
                        (text, (job.done * 100).checked_div(job.total).unwrap_or(0))
                    }),
                    error: job.and_then(|job| job.error.clone()),
                }
            })
            .collect();
        let count = rows
            .iter()
            .filter(|row| row.installed || os_slug.as_deref() == Some(row.slug))
            .count();
        let busy = rows.iter().filter(|row| row.progress.is_some()).count();
        let mut summary = match count {
            0 => crate::t("engines-none-installed"),
            count => crate::t1("engines-installed", "count", count),
        };
        if busy > 0 {
            summary.push_str(&format!(" · {} in progress", busy));
        }
        EnginesFold {
            rows,
            summary,
            busy: busy > 0,
        }
    }
}

async fn engines_fragment(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let _ = signed_in!(state, client, headers, "/settings");
    page(
        StatusCode::OK,
        EnginesFragment {
            engines: state.engines_fold(None).await,
        },
    )
}

/// Install, update or remove one of our engines. The browser names only
/// the engine; what is fetched, and its hash, come from the manifest.
async fn change_engine(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((slug, action)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let user = session.user.id;
    let actor = session.user.name.clone();
    let (Some(engines), Some(release)) =
        (crate::engines::installed(), crate::engines::release(&slug))
    else {
        return (StatusCode::NOT_FOUND, "no such engine\n").into_response();
    };
    // The fold re-renders with the job, and polls while it runs.
    let back_here = || back("/settings?open=engines#engines");
    match action.as_str() {
        "install" | "update" => {
            {
                let mut jobs = state
                    .engine_jobs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if jobs
                    .get(release.slug)
                    .is_some_and(|job| job.error.is_none())
                {
                    return back_here();
                }
                jobs.insert(
                    release.slug.to_owned(),
                    EngineJob {
                        setup: false,
                        updating: engines.version(release.slug).is_some(),
                        version: release.version,
                        done: 0,
                        total: release.asset().map_or(0, |asset| asset.size),
                        error: None,
                        stop: Arc::default(),
                    },
                );
            }
            let jobs = state.engine_jobs.clone();
            let store = state.store.clone();
            // A first engine that speaks without further setup becomes the
            // voice of every workspace left on an OS default that can't.
            let speaks_now = release.slug == "espeak-ng"
                && engines.version(release.slug).is_none()
                && !state.setup.server.os_default().available;
            tokio::task::spawn_blocking(move || {
                let _ = store.record(
                    Some(user),
                    &actor,
                    "engine.install",
                    &format!("{} {}", release.name, release.version),
                );
                let progress = |done: u64, total: u64| {
                    if let Some(job) = jobs
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .get_mut(release.slug)
                    {
                        job.done = done;
                        job.total = total;
                    }
                };
                let result = engines.install(release.slug, &progress);
                let mut jobs = jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                match result {
                    Ok(()) => {
                        jobs.remove(release.slug);
                        if speaks_now {
                            use_new_engine(&store, user, release.slug, &actor);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(engine = release.slug, %error, "engine install failed");
                        let _ = store.record(
                            Some(user),
                            "server",
                            "engine.install.failed",
                            &format!("{}: {error}", release.name),
                        );
                        if let Some(job) = jobs.get_mut(release.slug) {
                            job.error = Some(error.to_string());
                        }
                    }
                }
            });
            back_here()
        }
        "remove" => {
            // Workspaces speaking with it (chosen, or through OS default)
            // must switch first; otherwise it is stopped, then removed.
            let os = state.setup.server.os_default();
            let os_default = os.available && os.engine.as_deref() == Some(release.slug);
            let users = blocking(&state.store, move |store| {
                store.workspaces_using(release.slug, None, os_default)
            })
            .await
            .unwrap_or_default();
            if !users.is_empty() {
                return (
                    StatusCode::CONFLICT,
                    format!("used by {}\n", users.join(", ")),
                )
                    .into_response();
            }
            state.setup.server.stop_engine(release.slug, None).await;
            crate::engines::forget_pocket_status();
            state
                .engine_jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(release.slug);
            let removed = tokio::task::spawn_blocking(move || {
                engines.remove(release.slug)?;
                let _ = store_record(&state.store, user, &actor, release.name);
                Ok::<_, crate::engines::EngineError>(())
            })
            .await;
            match removed {
                Ok(Ok(())) => back_here(),
                _ => (StatusCode::INTERNAL_SERVER_ERROR, "something went wrong\n").into_response(),
            }
        }
        // Pocket TTS's download: it ends, keeping what finished.
        "stop" => {
            if let Some(job) = state
                .engine_jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(release.slug)
                .filter(|job| job.setup && job.error.is_none())
            {
                job.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            back_here()
        }
        "dismiss" => {
            state
                .engine_jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(release.slug);
            back_here()
        }
        _ => (StatusCode::NOT_FOUND, "no such action\n").into_response(),
    }
}

fn store_record(store: &Store, user: UserId, actor: &str, name: &str) -> Result<(), StoreError> {
    store.record(Some(user), actor, "engine.remove", name)
}

#[derive(Deserialize, Default)]
struct SettingsQuery {
    /// A card to unfold, or a device's, agent's or board's pop-up to open.
    #[serde(default)]
    open: String,
    /// A refusal for the open pop-up, and a refused New workspace.
    #[serde(default)]
    error: String,
    #[serde(default)]
    new: String,
    /// The open board's page of items, its Delete pop-up, and the files
    /// a multi-file upload didn't add.
    #[serde(default)]
    page: String,
    #[serde(default)]
    delete: String,
    #[serde(default)]
    skipped: String,
    /// `openai-http`: open its Edit form.
    #[serde(default)]
    edit: String,
    /// An engine whose Remove pop-up is open.
    #[serde(default)]
    remove: String,
}

/// The licenses Pocket TTS's model comes under (its SPEC), shown on the
/// Set up form beside Kyutai's agreement.
const POCKET_MODEL_LICENSES: &[&str] = &["cc-by-4.0", "pocket-tts-acceptable-use"];

/// Pocket TTS › Set up: save the token, then download the model (if
/// missing) and the ticked voices, with the licenses accepted.
async fn pocket_setup(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let who = Who::of(&session, &headers);
    let refuse = |message: &str| {
        let state = state.clone();
        let message = message.to_owned();
        let who = who.clone();
        async move {
            settings_page(
                &state,
                &who,
                "engines".into(),
                Some(EngineEdit::Pocket(Some(message))),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await
        }
    };
    let Some(Some(_)) = crate::engines::installed().map(|engines| engines.version("pocket-tts"))
    else {
        return (StatusCode::NOT_FOUND, "Pocket TTS isn't installed\n").into_response();
    };
    let Ok(Ok(status)) = tokio::task::spawn_blocking(crate::engines::pocket_status).await else {
        return refuse(&crate::t("error-pocket-no-answer")).await;
    };
    let token = form.get("hf_token").map_or("", |token| token.trim());
    if token.len() > 512 || token.chars().any(char::is_control) {
        return refuse(&crate::t("error-token")).await;
    }
    let voices: Vec<String> = form
        .iter()
        .filter(|(_, value)| *value == "1")
        .filter_map(|(key, _)| key.strip_prefix("voice:"))
        .filter(|id| {
            status
                .voices
                .iter()
                .any(|voice| voice.id == *id && !voice.installed)
        })
        .map(str::to_owned)
        .collect();
    if status.model_installed && voices.is_empty() {
        return refuse(&crate::t("error-choose-voice")).await;
    }
    if form.get("accept").map(String::as_str) != Some("1") {
        return refuse(&crate::t("error-accept-licenses")).await;
    }
    if !token.is_empty() {
        let mut settings = crate::engines::settings();
        settings.pocket = Some(crate::engines::PocketSettings {
            hf_token: token.to_owned(),
        });
        crate::engines::set_settings(settings);
        if !state.save_settings().await {
            tracing::warn!("couldn't save the engine settings; they hold until a restart");
        }
    }
    // What the admin saw and accepted: the model's, and each voice's.
    let mut licenses: Vec<String> = Vec::new();
    if !status.model_installed {
        licenses.extend(POCKET_MODEL_LICENSES.iter().map(|id| (*id).to_owned()));
    }
    for voice in status
        .voices
        .iter()
        .filter(|voice| voices.contains(&voice.id))
    {
        if !licenses.contains(&voice.license_id) {
            licenses.push(voice.license_id.clone());
        }
    }
    let steps = voices.len().max(1) as u64;
    let stop: Arc<std::sync::atomic::AtomicBool> = Arc::default();
    {
        let mut jobs = state
            .engine_jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if jobs
            .get("pocket-tts")
            .is_some_and(|job| job.error.is_none())
        {
            return back("/settings?open=engines#engines");
        }
        jobs.insert(
            "pocket-tts".to_owned(),
            EngineJob {
                setup: true,
                updating: false,
                version: "",
                done: 0,
                total: steps,
                error: None,
                stop: stop.clone(),
            },
        );
    }
    // Recorded in the activity log as it is, so in one language.
    let voices_named =
        |count: usize| format!("{count} {}", if count == 1 { "voice" } else { "voices" });
    let detail = match (status.model_installed, voices.len()) {
        (false, 0) => "Pocket TTS model".to_owned(),
        (false, count) => format!("Pocket TTS model and {}", voices_named(count)),
        (true, count) => format!("Pocket TTS {}", voices_named(count)),
    };
    let jobs = state.engine_jobs.clone();
    let store = state.store.clone();
    let (user, actor) = (session.user.id, session.user.name.clone());
    tokio::task::spawn_blocking(move || {
        let _ = store.record(Some(user), &actor, "engine.setup", &detail);
        let result = crate::engines::pocket_setup(&voices, &licenses, &stop, |done| {
            if let Some(job) = jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut("pocket-tts")
            {
                job.done = done as u64;
            }
        });
        let mut jobs = jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match result {
            Ok(()) => {
                jobs.remove("pocket-tts");
            }
            Err(_) if stop.load(std::sync::atomic::Ordering::Relaxed) => {
                jobs.remove("pocket-tts");
                let _ = store.record(Some(user), &actor, "engine.setup.stopped", &detail);
            }
            Err(error) => {
                tracing::warn!(%error, "Pocket TTS setup failed");
                let _ = store.record(Some(user), "server", "engine.setup.failed", &detail);
                if let Some(job) = jobs.get_mut("pocket-tts") {
                    job.error = Some(error);
                }
            }
        }
    });
    back("/settings?open=engines#engines")
}

/// Pocket TTS › an installed voice's Remove: refused while a workspace
/// speaks with it; its process stops first.
async fn pocket_remove_voice(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Path(voice): Path<String>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let Ok(Ok(status)) = tokio::task::spawn_blocking(crate::engines::pocket_status).await else {
        return (StatusCode::NOT_FOUND, "Pocket TTS isn't set up\n").into_response();
    };
    let Some(found) = status.voices.iter().find(|v| v.id == voice && v.installed) else {
        return (StatusCode::NOT_FOUND, "no such voice\n").into_response();
    };
    let name = found.name.clone();
    let id = voice.clone();
    let users = blocking(&state.store, move |store| {
        store.workspaces_using("pocket-tts", Some(&id), false)
    })
    .await
    .unwrap_or_default();
    if !users.is_empty() {
        return settings_page(
            &state,
            &Who::of(&session, &headers),
            "engines".into(),
            Some(EngineEdit::Pocket(Some(crate::t2(
                "error-voice-in-use",
                "name",
                name.clone(),
                "names",
                users.join(", "),
            )))),
            StatusCode::CONFLICT,
        )
        .await;
    }
    state
        .setup
        .server
        .stop_engine("pocket-tts", Some(&voice))
        .await;
    let removed = tokio::task::spawn_blocking(move || crate::engines::pocket_remove_voice(&voice))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    if let Err(error) = removed {
        tracing::warn!(%error, "couldn't remove a Pocket TTS voice");
        return settings_page(
            &state,
            &Who::of(&session, &headers),
            "engines".into(),
            Some(EngineEdit::Pocket(Some(crate::t1(
                "error-couldnt-remove",
                "name",
                name.clone(),
            )))),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await;
    }
    let _ = state.store.record(
        Some(session.user.id),
        &session.user.name,
        "engine.voice.remove",
        &name,
    );
    back("/settings?open=engines&edit=pocket-tts#engines")
}

#[derive(Deserialize)]
struct ServerForm {
    longest_sound: Option<String>,
    upload_seconds: Option<String>,
    upload_megabytes: Option<String>,
    log_level: Option<String>,
}

/// Settings › Server: saved in the database and in effect at once.
/// A form sends either the numbers or the log level.
async fn save_server_settings(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<ServerForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let mut settings =
        crate::web::settings::WebSettings::current(state.setup.server.devices().groups());
    let number = |text: &Option<String>| -> Result<Option<u64>, ()> {
        match text.as_deref().map(str::trim) {
            None => Ok(None),
            Some(text) => text.parse().map(Some).map_err(|_| ()),
        }
    };
    let parsed = (|| -> Result<(), ()> {
        if let Some(value) = number(&form.longest_sound)? {
            settings.server.longest_sound_seconds = Some(value);
        }
        if let Some(value) = number(&form.upload_seconds)? {
            settings.server.upload_seconds = Some(value);
        }
        if let Some(value) = number(&form.upload_megabytes)? {
            settings.server.upload_megabytes = Some(value);
        }
        if let Some(level) = &form.log_level {
            settings.server.log_level = Some(
                crate::web::settings::parse_value(&format!("\"{level}\""))
                    .ok()
                    .and_then(|value| value.try_into().ok())
                    .ok_or(())?,
            );
        }
        Ok(())
    })();
    let refused = match parsed {
        Err(()) => Some(crate::t("error-whole-numbers")),
        Ok(()) => settings.server.check().err(),
    };
    if let Some(message) = refused {
        let mut who = Who::of(&session, &headers);
        who.server_error = Some(message);
        return settings_page(
            &state,
            &who,
            "server".into(),
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    settings.apply(state.setup.server.devices().groups());
    if !state.save_settings().await {
        tracing::warn!("Settings › Server wasn't saved");
    }
    back("/settings?open=server#server")
}

#[derive(Deserialize)]
struct PasswordForm {
    /// The password now; asked only when one is set.
    #[serde(default)]
    current: String,
    password: String,
    /// The new password again, to catch a typo.
    confirm: String,
}

/// Settings › Account › Password: set or change it. Changing needs the
/// current password (rate-limited like signing in). Every other browser
/// is signed out; this one stays signed in.
async fn change_password(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<PasswordForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let mut who = Who::of(&session, &headers);
    let refuse = |who: &mut Who, message: String| {
        who.password_error = Some(message);
    };
    let name = session.user.name.clone();
    let has_password = blocking(&state.store, {
        let name = name.clone();
        move |store| {
            Ok(store
                .user_with_password(&name)?
                .is_some_and(|(_, hash)| hash.is_some()))
        }
    })
    .await
    .unwrap_or(true);
    if has_password {
        match state
            .auth
            .check_password(&name, form.current, client.address)
            .await
        {
            Ok(true) => {}
            Ok(false) => refuse(&mut who, crate::t("error-wrong-password")),
            Err(wait) => refuse(
                &mut who,
                crate::t1("error-too-many", "seconds", wait.as_secs().max(1)),
            ),
        }
    }
    if who.password_error.is_none() && form.password != form.confirm {
        refuse(&mut who, crate::t("error-password-mismatch"));
    }
    if who.password_error.is_none()
        && let Err(error) = crate::accounts::validate_password(&form.password)
    {
        let mut message = error.to_string();
        if let Some(first) = message.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        refuse(&mut who, format!("{message}."));
    }
    if who.password_error.is_some() {
        return settings_page(
            &state,
            &who,
            "account".into(),
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let browser = super::auth::browser_of(&headers);
    let (user, actor) = (session.user.id, session.user.name.clone());
    let password = form.password;
    let secret = tokio::task::spawn_blocking({
        let store = state.store.clone();
        move || -> Option<String> {
            let hash = crate::accounts::hash_password(&password).ok()?;
            store.set_password(user, Some(&hash), &actor).ok()?;
            store
                .create_session_on(user, super::auth::SESSION_IDLE, browser.as_deref())
                .ok()
                .map(|secret| secret.expose().to_owned())
        }
    })
    .await
    .ok()
    .flatten();
    let Some(secret) = secret else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "something went wrong\n").into_response();
    };
    let mut response = back("/settings?open=account#account");
    response.headers_mut().insert(
        header::SET_COOKIE,
        super::auth::set_cookie(&secret, client.https),
    );
    response
}

/// Settings › Account › Sign out, for another signed-in browser.
async fn end_sign_in(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let (user, actor) = (session.user.id, session.user.name.clone());
    let secret = super::auth::session_secret(&headers).unwrap_or_default();
    let ended = blocking(&state.store, move |store| {
        // This browser signs out from the header, not here.
        if store
            .sessions_of(user, &secret)?
            .iter()
            .any(|sign_in| sign_in.id == id && sign_in.current)
        {
            return Err(StoreError::NotFound("sign-in".into()));
        }
        store.end_sign_in(user, id, &actor)
    })
    .await;
    match ended {
        Ok(()) => back("/settings?open=account#account"),
        Err(response) => response,
    }
}

/// The OpenAI-compatible engine's Edit form as saved.
fn endpoint_form(error: Option<String>, typed: Option<(&str, &str)>) -> EndpointForm {
    let saved = crate::engines::settings().openai;
    let (base_url, model) = match typed {
        Some((base_url, model)) => (base_url.to_owned(), model.to_owned()),
        None => saved
            .as_ref()
            .map(|endpoint| (endpoint.base_url.clone(), endpoint.model.clone()))
            .unwrap_or_default(),
    };
    EndpointForm {
        base_url,
        model,
        has_key: saved.is_some_and(|endpoint| endpoint.api_key.is_some()),
        error,
    }
}

#[derive(Deserialize)]
struct EndpointChange {
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    api_key: String,
}

/// Save the OpenAI-compatible endpoint: used from the next speech on.
async fn change_endpoint(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<EndpointChange>,
) -> Response {
    let session = signed_in!(state, client, headers, "/settings");
    let saved_key = crate::engines::settings()
        .openai
        .and_then(|endpoint| endpoint.api_key);
    let endpoint = match crate::engines::OpenAiEndpoint::checked(
        &form.base_url,
        &form.model,
        &form.api_key,
        saved_key,
    ) {
        Ok(endpoint) => endpoint,
        Err(error) => {
            let editing = EngineEdit::Endpoint(endpoint_form(
                Some(error),
                Some((&form.base_url, &form.model)),
            ));
            return settings_page(
                &state,
                &Who::of(&session, &headers),
                "engines".into(),
                Some(editing),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        }
    };
    // The log names the host and model, never the key.
    let detail = format!("{} · {}", endpoint.host(), endpoint.model);
    let mut settings = crate::engines::settings();
    settings.openai = Some(endpoint);
    crate::engines::set_settings(settings);
    if !state.save_settings().await {
        tracing::warn!("couldn't save the engine settings; they hold until a restart");
    }
    let actor = session.user.name.clone();
    let user = session.user.id;
    let _ = blocking(&state.store, move |store| {
        store.record(Some(user), &actor, "engine.endpoint", &detail)
    })
    .await;
    back("/settings?open=engines#engines")
}

async fn settings(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    Query(query): Query<SettingsQuery>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    // Keep the query (an open card, a filter) through the automatic sign-in.
    let here = uri
        .path_and_query()
        .map_or("/settings", |path| path.as_str());
    let session = signed_in!(state, client, headers, here);
    let editing = match query.edit.as_str() {
        "openai-http" => Some(EngineEdit::Endpoint(endpoint_form(None, None))),
        "pocket-tts" => Some(EngineEdit::Pocket(None)),
        _ => crate::engines::release(&query.remove).map(|release| EngineEdit::Remove(release.slug)),
    };
    let mut who = Who::of(&session, &headers);
    who.scope = scope.map(|Extension(scope)| scope.0);
    who.url = mcp_url(&headers, &client);
    settings_page_with(&state, &who, &query, editing, StatusCode::OK).await
}

/// The signed-in user and this browser's sign-in, for Settings › Account.
#[derive(Clone)]
struct Who {
    user: UserId,
    name: String,
    secret: String,
    /// A refused password change: why.
    password_error: Option<String>,
    /// Refused Settings › Server values: why.
    server_error: Option<String>,
    /// The workspace the address names, and the server's agent address.
    scope: Option<String>,
    url: String,
}

impl Who {
    fn of(session: &crate::store::Session, headers: &HeaderMap) -> Self {
        Self {
            user: session.user.id,
            name: session.user.name.clone(),
            secret: super::auth::session_secret(headers).unwrap_or_default(),
            password_error: None,
            server_error: None,
            scope: None,
            url: String::new(),
        }
    }
}

/// Settings › Server: ceilings that protect the machine.
pub struct ServerFold {
    pub longest_sound: u64,
    pub upload_seconds: u64,
    pub upload_megabytes: u64,
    pub log_levels: Vec<Choice>,
    pub log_label: String,
    pub data_dir: String,
    pub audio_dir: String,
    pub error: Option<String>,
}

impl ServerFold {
    pub fn summary(&self) -> String {
        let sound = if self.longest_sound == 0 {
            crate::t("server-sounds-any-length")
        } else {
            crate::t1("server-sounds-up-to", "seconds", self.longest_sound)
        };
        format!(
            "{sound} · {}",
            crate::t1("server-uploads-up-to", "megabytes", self.upload_megabytes)
        )
    }
}

fn log_label(level: crate::config::LogLevel) -> String {
    use crate::config::LogLevel;
    crate::t(match level {
        LogLevel::Error => "log-level-errors",
        LogLevel::Warning => "log-level-warnings",
        LogLevel::Info => "log-level-info",
        LogLevel::Debug => "log-level-debug",
        LogLevel::Trace => "log-level-trace",
    })
}

impl AppState {
    fn server_fold(&self, error: Option<String>) -> ServerFold {
        use crate::config::LogLevel;
        let server = crate::web::settings::server();
        let level = server.log_level.unwrap_or(LogLevel::Warning);
        ServerFold {
            longest_sound: server
                .longest_sound_seconds
                .unwrap_or(self.setup.server.profile_maximum_audio_seconds()),
            upload_seconds: server.upload_seconds(),
            upload_megabytes: server.upload_bytes() / (1024 * 1024),
            log_levels: [
                LogLevel::Error,
                LogLevel::Warning,
                LogLevel::Info,
                LogLevel::Debug,
            ]
            .into_iter()
            .map(|choice| Choice {
                value: format!("{choice:?}").to_lowercase(),
                label: log_label(choice),
                current: choice == level,
                disabled: false,
            })
            .collect(),
            log_label: log_label(level),
            data_dir: self.setup.data_dir.display().to_string(),
            audio_dir: self.setup.audio_dir.display().to_string(),
            error,
        }
    }
}

/// Settings › Account: the password and the browsers signed in.
pub struct AccountFold {
    pub name: String,
    pub has_password: bool,
    pub sign_ins: Vec<SignInRow>,
    pub password_error: Option<String>,
}

pub struct SignInRow {
    pub id: i64,
    pub browser: String,
    pub last: String,
    pub current: bool,
}

impl AccountFold {
    pub fn summary(&self) -> String {
        // Without a password every browser is signed in as it arrives, so
        // the list (and signing one out) means nothing until one is set.
        if !self.has_password {
            return crate::t("account-no-password");
        }
        let count = self.sign_ins.len();
        format!(
            "{} · {}",
            crate::t("account-password-set"),
            plural(count, "count-signed-in")
        )
    }
}

async fn settings_page(
    state: &AppState,
    who: &Who,
    open: String,
    editing: Option<EngineEdit>,
    status: StatusCode,
) -> Response {
    let query = SettingsQuery {
        open,
        ..SettingsQuery::default()
    };
    settings_page_with(state, who, &query, editing, status).await
}

/// Settings of the workspace the address names: its cards, then the
/// global ones.
async fn settings_page_with(
    state: &AppState,
    who: &Who,
    query: &SettingsQuery,
    editing: Option<EngineEdit>,
    status: StatusCode,
) -> Response {
    let (user, name, secret) = (who.user, who.name.clone(), who.secret.clone());
    let scope = who.scope.clone().map(Scope);
    let (mut shell, current) = match state.shell(user, scope.as_ref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    shell.new_error = match query.new.as_str() {
        "" => None,
        "exists" => Some(crate::t("error-id-taken")),
        "id" => Some(crate::t("error-workspace-id")),
        "name" => Some(crate::t("error-name-is-length")),
        _ => Some(crate::t("error-generic")),
    };
    shell.creating = shell.new_error.is_some();
    let groups = state.setup.server.devices().groups();
    let mut devices = state.device_rows(user).await;
    // Beside the group switches, a group switched off hides its devices.
    devices.retain(|row| group_on(row, groups));
    tag_suggestions(&mut devices, &query.open);
    let cards = match workspace_cards(state, user, &who.url, &devices).await {
        Ok(cards) => cards,
        Err(response) => return response,
    };
    for row in &mut devices {
        row.workspaces = cards
            .iter()
            .filter(|card| {
                card.devices
                    .iter()
                    .any(|chip| chip.on && chip.value == row.name)
            })
            .map(|card| card.name.clone())
            .collect();
    }
    // Hidden outputs last; the rest as Devices lists them.
    devices.sort_by_key(|row| row.hidden);
    let Some(workspace) = cards.into_iter().find(|card| card.slug == current.slug) else {
        return (StatusCode::NOT_FOUND, "no such workspace\n").into_response();
    };
    let listed = blocking(&state.store, move |store| {
        let scope = store.user(user);
        Ok((scope.tokens()?, scope.workspaces()?, scope.soundboards()?))
    })
    .await;
    let (tokens, workspaces, boards) = match listed {
        Ok(listed) => listed,
        Err(response) => return response,
    };
    let sounds_query = SoundsQuery {
        open: query.open.clone(),
        error: query.error.clone(),
        page: query.page.clone(),
        delete: query.delete.clone(),
        skipped: query.skipped.clone(),
    };
    let boards = board_cards(boards, &sounds_query);
    let agents = agent_rows(tokens, &workspaces, &query.open);
    let opened = |anchor: &str| query.open == anchor;
    let device_error = devices
        .iter()
        .any(|row| opened(&row.anchor))
        .then(|| device_error(&query.error))
        .flatten();
    let agent_error = agents
        .iter()
        .any(|agent| agent.open)
        .then(|| agent_error(&query.error))
        .flatten();
    let creating_board = query.open == "new";
    let board_error = (creating_board || boards.iter().any(|board| board.open))
        .then(|| skipped_error(&query.skipped).or_else(|| sounds_error(&query.error)))
        .flatten();
    let open = query.open.clone();
    let loaded = blocking(&state.store, move |store| {
        let log: Vec<AuditEntry> = store.audit_entries(30)?;
        let has_password = store
            .user_with_password(&name)?
            .is_some_and(|(_, hash)| hash.is_some());
        let sign_ins = store.sessions_of(user, &secret)?;
        Ok((log, has_password, sign_ins))
    })
    .await;
    let (log, has_password, sign_ins) = match loaded {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    let network = &state.setup.network;
    let audio = match (network.udp, network.tcp) {
        (Some(udp), Some(tcp)) if tcp.port() == udp.port().wrapping_add(1) => {
            format!("udp/tcp {}–{}", udp.port(), tcp.port())
        }
        (Some(udp), Some(tcp)) => format!("udp {} · tcp {}", udp.port(), tcp.port()),
        (Some(udp), None) => format!("udp {}", udp.port()),
        _ => "—".into(),
    };
    page(
        status,
        SettingsPage {
            nav: "settings",
            can_sign_out: state.can_sign_out().await,
            live: state.live_count(),
            shell,
            open,
            workspace,
            hidden_devices: devices.iter().filter(|row| row.hidden).count(),
            devices,
            this_computer_on: groups.this_computer(),
            browsers_on: groups.browsers(),
            agents,
            boards,
            device_error,
            agent_error,
            board_error,
            creating_board,
            upload_note: upload_note(),
            no_error: None,
            addresses: reachable(&network.http),
            audio,
            proxies: network
                .trusted_proxies
                .iter()
                .map(ToString::to_string)
                .collect(),
            engines: state.engines_fold(editing).await,
            server: state.server_fold(who.server_error.clone()),
            account: AccountFold {
                name: who.name.clone(),
                has_password,
                sign_ins: sign_ins
                    .into_iter()
                    .map(|sign_in| SignInRow {
                        id: sign_in.id,
                        browser: sign_in
                            .browser
                            .unwrap_or_else(|| crate::t("unknown-browser")),
                        last: if sign_in.current || now() - sign_in.last_seen_at < 120 {
                            crate::t("active-now")
                        } else {
                            ago(sign_in.last_seen_at)
                        },
                        current: sign_in.current,
                    })
                    .collect(),
                password_error: who.password_error.clone(),
            },
            log: log
                .iter()
                .map(|entry| AuditRow {
                    at: entry.at,
                    text: audit_text(entry),
                })
                .collect(),
            version: env!("CARGO_PKG_VERSION"),
            running_for: span(now() - state.started.unix_timestamp()),
        },
    )
}

// ── Sounds: the user's soundboards ──────────────────────

pub struct BoardCard {
    pub slug: String,
    pub name: String,
    pub summary: String,
    /// Its items over several pages: which one shows.
    pub pager: Option<Pager>,
    /// The Delete board pop-up is open.
    pub confirm_delete: bool,
    /// Items, for the Delete board pop-up.
    pub count: usize,
    pub open: bool,
    pub items: Vec<SoundRow>,
    /// The workspaces whose agents may play it, by name.
    pub used_by: Vec<String>,
}

/// Items shown per page of a soundboard.
const SOUNDS_PER_PAGE: usize = 25;

/// One page of a board's items: 1-based, with the range shown.
pub struct Pager {
    pub page: usize,
    pub pages: usize,
    pub first: usize,
    pub last: usize,
    pub total: usize,
    /// Page numbers to link: the first, the last, and those next to this
    /// one; `None` where pages are skipped.
    pub numbers: Vec<Option<usize>>,
}

impl Pager {
    /// The page `wanted` names ("", a number, or "last"), within range;
    /// `None` when every item fits on one page.
    fn new(total: usize, wanted: &str) -> Option<Self> {
        let pages = total.div_ceil(SOUNDS_PER_PAGE);
        if pages <= 1 {
            return None;
        }
        let page = match wanted {
            "last" => pages,
            other => other.parse().unwrap_or(1).clamp(1, pages),
        };
        let mut numbers = Vec::new();
        for number in 1..=pages {
            if number == 1 || number == pages || number.abs_diff(page) <= 1 {
                numbers.push(Some(number));
            } else if numbers.last() != Some(&None) {
                numbers.push(None);
            }
        }
        Some(Self {
            page,
            pages,
            first: (page - 1) * SOUNDS_PER_PAGE + 1,
            last: (page * SOUNDS_PER_PAGE).min(total),
            total,
            numbers,
        })
    }
}

pub struct SoundRow {
    pub slug: String,
    pub name: String,
    pub detail: String,
    /// A phrase's text, for its edit form; `None` for a sound.
    pub phrase: Option<String>,
}

#[derive(Template)]
#[template(path = "sounds.html")]
struct SoundsPage {
    nav: &'static str,
    can_sign_out: bool,
    live: usize,
    shell: Shell,
    /// The workspace's boards, and the others it could add.
    boards: Vec<BoardCard>,
    others: Vec<BoardCard>,
    /// A refusal: in the open pop-up, else above the boards.
    error: Option<String>,
    top_error: Option<String>,
    creating: bool,
    /// The Upload button's info: formats and the server's limits.
    upload_note: String,
}

#[derive(Deserialize, Default)]
struct SoundsQuery {
    #[serde(default)]
    open: String,
    #[serde(default)]
    error: String,
    /// The open board's page of items: a number, or `last`.
    #[serde(default)]
    page: String,
    /// A board whose Delete pop-up is open.
    #[serde(default)]
    delete: String,
    /// Several files uploaded at once: those not added, as comma-separated
    /// `name:code` pairs.
    #[serde(default)]
    skipped: String,
}

/// Files a multi-file upload didn't add, grouped by why: `skipped` is
/// comma-separated `name:code` pairs (a group may end with `N more:code`).
fn skipped_error(skipped: &str) -> Option<String> {
    let server = crate::web::settings::server();
    let reason = |code: &str| match code {
        "big" => crate::t1(
            "skipped-big",
            "megabytes",
            server.upload_bytes() / (1024 * 1024),
        ),
        "long" => crate::t1("skipped-long", "seconds", server.upload_seconds()),
        "format" => crate::t("skipped-format"),
        "decode" => crate::t("skipped-decode"),
        "length" => crate::t("skipped-length"),
        _ => crate::t("skipped-other"),
    };
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for entry in skipped.split(',').take(64) {
        let (name, code) = entry.rsplit_once(':').unwrap_or((entry, ""));
        let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
        if name.trim().is_empty() {
            continue;
        }
        let why = reason(code);
        match groups.iter_mut().find(|(reason, _)| *reason == why) {
            Some((_, names)) => names.push(name),
            None => groups.push((why, vec![name])),
        }
    }
    if groups.is_empty() {
        return None;
    }
    let parts: Vec<String> = groups
        .into_iter()
        .map(|(why, names)| crate::t2("skipped-group", "names", names.join(", "), "reason", why))
        .collect();
    Some(crate::t1("skipped", "groups", parts.join("; ")))
}

fn sound_detail(kind: &crate::store::SoundKind) -> String {
    match kind {
        crate::store::SoundKind::Phrase(text) => crate::t1("sound-phrase", "text", text.clone()),
        crate::store::SoundKind::Sound {
            duration_ms, bytes, ..
        } => {
            let seconds = duration_ms.div_ceil(1000);
            let size = if *bytes >= 1024 * 1024 {
                format!("{:.1} MB", *bytes as f64 / (1024.0 * 1024.0))
            } else {
                format!("{} KB", bytes.div_ceil(1024))
            };
            format!(
                "{} · {}:{:02} · {size}",
                crate::t("sound-file"),
                seconds / 60,
                seconds % 60
            )
        }
    }
}

fn sounds_error(code: &str) -> Option<String> {
    Some(crate::t(match code {
        "" => return None,
        "name" => "error-names-length",
        "phrase" => "error-phrase-length",
        "id" => "error-item-id",
        "big" | "long" | "format" | "decode" | "length" => return Some(upload_error(code)),
        _ => "error-generic",
    }))
}

fn upload_error(code: &str) -> String {
    let server = crate::web::settings::server();
    match code {
        "big" => crate::t1(
            "error-file-big",
            "megabytes",
            server.upload_bytes() / (1024 * 1024),
        ),
        "long" => crate::t1("error-file-long", "seconds", server.upload_seconds()),
        "decode" => crate::t("error-file-decode"),
        "length" => crate::t("error-file-length"),
        _ => crate::t("error-file-format"),
    }
}

/// Every board as its pop-up shows it; `query` opens one, at a page.
fn board_cards(boards: Vec<crate::store::Soundboard>, query: &SoundsQuery) -> Vec<BoardCard> {
    boards
        .into_iter()
        .map(|board| {
            let count = board.items.len();
            let open = query.open == board.slug;
            let pager = Pager::new(count, if open { &query.page } else { "" });
            let shown = pager
                .as_ref()
                .map_or(0..count, |pager| pager.first - 1..pager.last);
            BoardCard {
                pager,
                confirm_delete: query.delete == board.slug,
                count,
                summary: plural(count, "count-items"),
                open,
                items: board.items[shown]
                    .iter()
                    .map(|item| SoundRow {
                        slug: item.slug.clone(),
                        name: item.name.clone(),
                        detail: sound_detail(&item.kind),
                        phrase: match &item.kind {
                            crate::store::SoundKind::Phrase(text) => Some(text.clone()),
                            crate::store::SoundKind::Sound { .. } => None,
                        },
                    })
                    .collect(),
                used_by: board.used_by,
                slug: board.slug,
                name: board.name,
            }
        })
        .collect()
}

/// The Upload button's info: formats and the server's limits.
fn upload_note() -> String {
    let server = crate::web::settings::server();
    crate::t2(
        "upload-note",
        "seconds",
        server.upload_seconds(),
        "megabytes",
        server.upload_bytes() / (1024 * 1024),
    )
}

async fn sounds(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
    Query(query): Query<SoundsQuery>,
) -> Response {
    let session = signed_in!(state, client, headers, "/sounds");
    let user = session.user.id;
    let (shell, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let id = current.id;
    let (boards, policy) = match blocking(&state.store, move |store| {
        Ok((store.user(user).soundboards()?, store.workspace_policy(id)?))
    })
    .await
    {
        Ok(found) => found,
        Err(response) => return response,
    };
    let (boards, others): (Vec<BoardCard>, Vec<BoardCard>) = board_cards(boards, &query)
        .into_iter()
        .partition(|board| policy.boards.contains(&board.slug));
    let creating = query.open == "new";
    let error = skipped_error(&query.skipped).or_else(|| sounds_error(&query.error));
    let top_error = error
        .clone()
        .filter(|_| !creating && !boards.iter().any(|board| board.open));
    page(
        StatusCode::OK,
        SoundsPage {
            nav: "sounds",
            can_sign_out: state.can_sign_out().await,
            live: state.live_count(),
            shell,
            boards,
            others,
            creating,
            error,
            top_error,
            upload_note: upload_note(),
        },
    )
}

fn sounds_back(from: &str, open: &str, error: Option<&str>) -> Response {
    sounds_back_at(from, open, error, "")
}

/// Back to a board's pop-up on the page the change came from (`settings`,
/// else the Sounds tab), at `page` of its items ("" for the first, a
/// number, or `last`).
fn sounds_back_at(from: &str, open: &str, error: Option<&str>, page: &str) -> Response {
    let path = if from == "settings" {
        "/settings"
    } else {
        "/sounds"
    };
    let error = error
        .map(|code| format!("&error={code}"))
        .unwrap_or_default();
    let page = match page {
        "" | "1" => String::new(),
        "last" => "&page=last".to_owned(),
        page => page
            .parse::<usize>()
            .map(|page| format!("&page={page}"))
            .unwrap_or_default(),
    };
    back(&format!("{path}?open={open}{page}{error}"))
}

/// A store refusal on Sounds, as one of the page's error codes.
fn sounds_code(error: &StoreError) -> &'static str {
    match error {
        StoreError::InvalidLabel | StoreError::InvalidName(_) => "name",
        StoreError::AlreadyExists(_) | StoreError::InvalidSlug(_) => "id",
        StoreError::Refused(_) => "phrase",
        _ => "error",
    }
}

#[derive(Deserialize)]
struct BoardForm {
    #[serde(default)]
    name: String,
    text: Option<String>,
    /// The page of items the form was on, to come back to.
    #[serde(default)]
    page: String,
    /// `settings`: back to Settings, else the Sounds tab.
    #[serde(default)]
    from: String,
}

/// New soundboard: made, and enabled in the workspace the address names.
async fn create_board(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    scope: Option<Extension<Scope>>,
    headers: HeaderMap,
    Form(form): Form<BoardForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/sounds");
    let (user, actor) = (session.user.id, session.user.name.clone());
    let (_, current) = match state.shell(user, scope.as_deref()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let from = form.from.clone();
    let made = tokio::task::spawn_blocking({
        let store = state.store.clone();
        move || -> Result<String, StoreError> {
            let slug = store.user(user).create_soundboard(&form.name, &actor)?;
            let workspace = store.user(user).workspace(&current.slug)?;
            let mut policy = store.workspace_policy(current.id)?;
            policy.boards.push(slug.clone());
            workspace.set_policy(&policy, &actor)?;
            Ok(slug)
        }
    })
    .await;
    match made {
        Ok(Ok(slug)) => {
            state.setup.server.notify_tools_changed().await;
            sounds_back(&from, &slug, None)
        }
        Ok(Err(error)) => sounds_back(&from, "new", Some(sounds_code(&error))),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "failed\n").into_response(),
    }
}

/// Sounds › a board: rename, delete, add a phrase.
async fn change_board(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((board, action)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<BoardForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/sounds");
    let (user, actor) = (session.user.id, session.user.name.clone());
    let audio_dir = state.setup.audio_dir.clone();
    let target = board.clone();
    let from = form.from.clone();
    let deleting = action == "delete";
    // A new phrase is last: show the page it's on.
    let back_page = if action == "phrase" {
        "last".to_owned()
    } else {
        form.page.clone()
    };
    let done = tokio::task::spawn_blocking({
        let store = state.store.clone();
        move || -> Result<(), StoreError> {
            let scope = store.user(user);
            match action.as_str() {
                "rename" => scope.rename_soundboard(&target, &form.name, &actor),
                "delete" => {
                    let unused = scope.delete_soundboard(&target, &actor)?;
                    crate::web::sounds::remove(&audio_dir, &unused);
                    Ok(())
                }
                "phrase" => scope
                    .add_sound_item(
                        &target,
                        &crate::store::NewItem {
                            slug: None,
                            name: form.name,
                            kind: crate::store::SoundKind::Phrase(form.text.unwrap_or_default()),
                        },
                        &actor,
                    )
                    .map(|_| ()),
                _ => Err(StoreError::NotFound("action".into())),
            }
        }
    })
    .await;
    match done {
        Ok(Ok(())) if deleting => {
            state.setup.server.notify_tools_changed().await;
            sounds_back_at(&from, "", None, "")
        }
        Ok(Ok(())) => {
            state.setup.server.notify_tools_changed().await;
            sounds_back_at(&from, &board, None, &back_page)
        }
        Ok(Err(StoreError::NotFound(_))) => (StatusCode::NOT_FOUND, "not found\n").into_response(),
        Ok(Err(error)) => sounds_back_at(&from, &board, Some(sounds_code(&error)), &back_page),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "failed\n").into_response(),
    }
}

/// Sounds › Upload: the file is the request body, its name in
/// `X-File-Name` (the item's name). Checked, then kept under a name the
/// server chooses.
async fn upload_sound(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(board): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let session = signed_in!(state, client, headers, "/sounds");
    let (user, actor) = (session.user.id, session.user.name.clone());
    let server = crate::web::settings::server();
    let audio_dir = state.setup.audio_dir.clone();
    let name = headers
        .get("x-file-name")
        .and_then(|value| value.to_str().ok())
        .map(percent_decode)
        .unwrap_or_default();
    // The file's name without its extension.
    let name = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.trim().is_empty() => stem.trim().to_owned(),
        _ if !name.trim().is_empty() => name.trim().to_owned(),
        _ => "Sound".to_owned(),
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let target = board.clone();
    let done = tokio::task::spawn_blocking({
        let store = state.store.clone();
        move || -> Result<(), &'static str> {
            let scope = store.user(user);
            scope.soundboard(&target).map_err(|_| "error")?;
            let stored = crate::web::sounds::store(
                &audio_dir,
                &body,
                server.upload_bytes(),
                Some(Duration::from_secs(server.upload_seconds())),
            )
            .map_err(|refused| {
                if let crate::web::sounds::Refused::Storage(error) = &refused {
                    tracing::warn!(%error, "an uploaded sound wasn't saved");
                }
                refused.code()
            })?;
            let file = stored.file.clone();
            scope
                .add_sound_item(
                    &target,
                    &crate::store::NewItem {
                        slug: None,
                        name,
                        kind: crate::store::SoundKind::Sound {
                            file: stored.file,
                            duration_ms: stored.duration_ms,
                            bytes: stored.bytes,
                        },
                    },
                    &actor,
                )
                .map_err(|error| {
                    crate::web::sounds::remove(&audio_dir, &[file]);
                    sounds_code(&error)
                })?;
            Ok(())
        }
    })
    .await;
    match done {
        Ok(Ok(())) => {
            state.setup.server.notify_tools_changed().await;
            sounds_back_at("", &board, None, "last")
        }
        Ok(Err(code)) => sounds_back("", &board, Some(code)),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "failed\n").into_response(),
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = text.get(index + 1..index + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Sounds › an item's Play: its audio, for this page to play. A sound is
/// its file; a phrase is spoken in the default workspace's voice. Nothing
/// plays on any device, and nothing goes in history.
async fn item_audio(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((_board, item)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let session = signed_in!(state, client, headers, "/sounds");
    let user = session.user.id;
    let found = blocking(&state.store, move |store| {
        let item = store
            .sound_item(user, &item)?
            .ok_or_else(|| StoreError::NotFound("item".into()))?;
        let default = store
            .user(user)
            .workspaces()?
            .into_iter()
            .find(|workspace| workspace.is_default)
            .ok_or_else(|| StoreError::NotFound("workspace".into()))?;
        Ok((item, default.id))
    })
    .await;
    let (item, workspace) = match found {
        Ok(found) => found,
        Err(response) => return response,
    };
    let refuse = |message: String| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            [(header::CACHE_CONTROL, "no-store")],
            message,
        )
            .into_response()
    };
    let (bytes, kind) = match item.kind {
        crate::store::SoundKind::Sound { file, .. } => {
            let Some(path) = crate::web::sounds::path(&state.setup.audio_dir, &file) else {
                return refuse("That sound's file is missing.".into());
            };
            let kind = match path.extension().and_then(|extension| extension.to_str()) {
                Some("mp3") => "audio/mpeg",
                Some("flac") => "audio/flac",
                Some("ogg") => "audio/ogg",
                _ => "audio/wav",
            };
            match tokio::task::spawn_blocking(move || std::fs::read(path)).await {
                Ok(Ok(bytes)) => (bytes, kind),
                _ => return refuse("That sound's file is missing.".into()),
            }
        }
        crate::store::SoundKind::Phrase(text) => {
            match state
                .setup
                .server
                .preview_phrase(text, (user, workspace))
                .await
            {
                Ok(bytes) => (bytes, "audio/wav"),
                Err(message) => return refuse(message),
            }
        }
    };
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

/// Sounds › an item: edit, remove.
async fn change_item(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((board, item, action)): Path<(String, String, String)>,
    headers: HeaderMap,
    Form(form): Form<BoardForm>,
) -> Response {
    let session = signed_in!(state, client, headers, "/sounds");
    let (user, actor) = (session.user.id, session.user.name.clone());
    let audio_dir = state.setup.audio_dir.clone();
    let back_page = form.page.clone();
    let from = form.from.clone();
    let done = tokio::task::spawn_blocking({
        let store = state.store.clone();
        move || -> Result<(), StoreError> {
            let scope = store.user(user);
            match action.as_str() {
                "edit" => scope.update_sound_item(&item, &form.name, form.text.as_deref(), &actor),
                "remove" => {
                    let file = scope.remove_sound_item(&item, &actor)?;
                    crate::web::sounds::remove(&audio_dir, &file.into_iter().collect::<Vec<_>>());
                    Ok(())
                }
                _ => Err(StoreError::NotFound("action".into())),
            }
        }
    })
    .await;
    match done {
        Ok(Ok(())) => {
            state.setup.server.notify_tools_changed().await;
            sounds_back_at(&from, &board, None, &back_page)
        }
        Ok(Err(StoreError::NotFound(_))) => (StatusCode::NOT_FOUND, "not found\n").into_response(),
        Ok(Err(error)) => sounds_back_at(&from, &board, Some(sounds_code(&error)), &back_page),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "failed\n").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::Pager;

    /// A board's items show 25 to a page; the page asked for is kept in
    /// range, and `last` is the page a new item lands on.
    #[test]
    fn soundboard_pages_hold_25_items() {
        assert!(Pager::new(25, "").is_none());
        let first = Pager::new(252, "").unwrap();
        assert_eq!(
            (first.page, first.pages, first.first, first.last),
            (1, 11, 1, 25)
        );
        let last = Pager::new(252, "last").unwrap();
        assert_eq!((last.page, last.first, last.last), (11, 251, 252));
        assert_eq!(Pager::new(252, "99").unwrap().page, 11);
        assert_eq!(Pager::new(252, "0").unwrap().page, 1);
        assert_eq!(Pager::new(252, "two").unwrap().page, 1);
        // Numbers to jump to: first, last, and either side of this page.
        assert_eq!(
            Pager::new(252, "5").unwrap().numbers,
            [Some(1), None, Some(4), Some(5), Some(6), None, Some(11)]
        );
        assert_eq!(
            Pager::new(60, "").unwrap().numbers,
            [Some(1), Some(2), Some(3)]
        );
    }
}
