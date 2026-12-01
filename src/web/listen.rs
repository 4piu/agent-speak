//! Browser devices (design.md §7, security-model.md §6.3).
//!
//! A browser becomes a device in one of two ways: "Listen on this device"
//! while signed in, or a single-use setup code from a signed-in screen
//! ("Add a device"). Either way it gets its own listen-only credential, an
//! `HttpOnly`, `SameSite=Strict` cookie scoped to `/listen`, separate from
//! the sign-in session: signing out doesn't stop it listening, and the
//! credential reaches only `/listen/*` and that device's own stream.

use std::{net::IpAddr, sync::Arc};

use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;

use super::{
    Client,
    auth::{AuthState, Throttle, page},
    webrtc::{self, WebRtcHub},
};
use crate::{
    playback::stream::{DeviceStreams, PageReport, PageState},
    store::{DeviceIdentity, SETUP_CODE_LIFETIME, Store, StoreError, UserId},
};

const DEVICE_COOKIE: &str = "ask_device";
const SECURE_DEVICE_COOKIE: &str = "__Secure-ask_device";
/// Like the session cookie, it outlives any server-side state; removing the
/// device is what ends it.
const COOKIE_MAX_AGE: i64 = 400 * 24 * 60 * 60;
/// A page report: state, output and a batch of diagnostic events.
const MAXIMUM_REPORT_BYTES: usize = 16 * 1024;
const MAXIMUM_REPORT_EVENTS: usize = 50;
const MAXIMUM_EVENT_CHARACTERS: usize = 300;

/// What the listen routes need besides sign-in.
#[derive(Clone)]
pub struct ListenSetup {
    pub hub: Arc<WebRtcHub>,
    pub streams: DeviceStreams,
    /// The host's outputs, whose names browser devices can't take.
    pub directory: crate::devices::DeviceDirectory,
}

impl ListenSetup {
    /// Whether a server output (saved or just discovered) has this name.
    async fn is_output_name(&self, name: &str) -> bool {
        self.directory
            .server_outputs(None)
            .await
            .iter()
            .any(|output| output.name == name)
    }
}

#[derive(Clone)]
struct ListenState {
    auth: AuthState,
    store: Arc<Store>,
    setup: ListenSetup,
    codes: Arc<Throttle>,
}

pub fn routes(auth: AuthState, setup: ListenSetup) -> Router {
    let state = ListenState {
        store: auth.store.clone(),
        auth,
        setup,
        codes: Arc::new(Throttle::default()),
    };
    let offers = Router::new()
        .route("/listen/offer", post(offer))
        .layer(DefaultBodyLimit::max(webrtc::MAXIMUM_OFFER_BYTES));
    Router::new()
        .route("/listen", get(listen_page))
        .route("/listen/device", post(listen_here))
        .route("/listen/code", post(use_code))
        .route(
            "/listen/report",
            post(report).layer(DefaultBodyLimit::max(MAXIMUM_REPORT_BYTES)),
        )
        .route("/static/listen.js", get(listen_js))
        .route("/devices/add", post(add_device))
        .route("/devices/{name}/rename", post(rename))
        .route("/devices/{name}/tags", post(retag))
        .route("/devices/{name}/remove", post(remove))
        .merge(offers)
        .with_state(state)
}

async fn listen_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../../static/listen.js"),
    )
        .into_response()
}

fn device_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SECURE_DEVICE_COOKIE || *name == DEVICE_COOKIE)
        .map(|(_, value)| value.to_owned())
}

fn set_device_cookie(secret: &str, https: bool) -> HeaderValue {
    let (name, secure) = if https {
        (SECURE_DEVICE_COOKIE, "; Secure")
    } else {
        (DEVICE_COOKIE, "")
    };
    HeaderValue::from_str(&format!(
        "{name}={secret}; Path=/listen; HttpOnly; SameSite=Strict{secure}; Max-Age={COOKIE_MAX_AGE}"
    ))
    .expect("device credentials are ASCII")
}

impl ListenState {
    /// The device behind the request's device cookie, with its name.
    async fn device(&self, headers: &HeaderMap) -> Option<(DeviceIdentity, String)> {
        self.device_with_tags(headers)
            .await
            .map(|(identity, name, _, _)| (identity, name))
    }

    async fn device_with_tags(
        &self,
        headers: &HeaderMap,
    ) -> Option<(DeviceIdentity, String, String, Vec<String>)> {
        let secret = device_cookie(headers)?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let identity = store.authenticate_device(&secret).ok()??;
            let device = store
                .user(identity.user)
                .devices()
                .ok()?
                .into_iter()
                .find(|device| device.id == identity.device)?;
            let label = device.label.unwrap_or_else(|| device.name.clone());
            Some((identity, device.name, label, device.tags))
        })
        .await
        .ok()?
    }

    /// Register a browser device for `user`; on success, the response that
    /// hands this browser its credential.
    async fn register(
        &self,
        user: UserId,
        form: &DeviceForm,
        https: bool,
    ) -> Result<Response, String> {
        // What was typed is the display name; the ID is made from it
        // ("Kitchen iPad" → `kitchen-ipad`), unique among the user's devices.
        let label = crate::store::clean_label(&form.name).map_err(|error| error.to_string())?;
        let (ids, labels) = self.names_in_use(user).await;
        let wanted = label.to_lowercase();
        if ids.iter().any(|id| id.to_lowercase() == wanted) || labels.contains(&wanted) {
            return Err(format!("“{label}” is already the name of a device"));
        }
        let mut used: std::collections::HashSet<String> = ids.into_iter().collect();
        let name = crate::devices::unique_device_alias(&label, used.len() + 1, &mut used);
        let label = (label != name).then_some(label);
        let store = self.store.clone();
        let created = tokio::task::spawn_blocking(move || {
            store
                .user(user)
                .add_named_browser_device(&name, label.as_deref(), &[])
        })
        .await
        .map_err(|_| "the device wasn't saved".to_owned())?;
        match created {
            Ok((_, credential)) => {
                let mut response = Redirect::to("/listen").into_response();
                response.headers_mut().insert(
                    header::SET_COOKIE,
                    set_device_cookie(credential.expose(), https),
                );
                Ok(response)
            }
            Err(error @ (StoreError::AlreadyExists(_) | StoreError::InvalidName(_) | StoreError::InvalidLabel)) => {
                Err(error.to_string())
            }
            Err(error) => {
                tracing::warn!(%error, "device not saved");
                Err("the device wasn't saved".into())
            }
        }
    }
}

#[derive(Template)]
#[template(path = "listen.html")]
struct ListenPage<'a> {
    /// This browser's device name, once it is one.
    device: Option<&'a str>,
    tags: String,
    /// Signed in, so "Listen on this device" works without a code.
    signed_in: bool,
    /// Signed in, so the admin pages are a link away ("Manage").
    can_manage: bool,
    name: &'a str,
    error: Option<String>,
}

#[derive(Deserialize)]
struct DeviceForm {
    name: String,
    #[serde(default)]
    code: String,
}

async fn listen_page(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    if let Some((_, _, name, tags)) = state.device_with_tags(&headers).await {
        let can_manage = state.auth.session(&headers).await.is_some();
        return page(
            StatusCode::OK,
            ListenPage {
                device: Some(&name),
                tags: if tags.is_empty() {
                    "None".into()
                } else {
                    tags.join(", ")
                },
                signed_in: false,
                can_manage,
                name: "",
                error: None,
            },
        );
    }
    let session = state.auth.session(&headers).await;
    let signed_in = session.is_some();
    if !signed_in && !state.auth.needs_password().await {
        // One user, no password: sign this browser in, as every page does.
        if let Err(response) = state
            .auth
            .require_session(&headers, client.https, "/listen")
            .await
        {
            return response;
        }
    }
    let suggested = match &session {
        Some(session) => state.suggested_name(&headers, session.user.id).await,
        None => String::new(),
    };
    page(
        StatusCode::OK,
        ListenPage {
            device: None,
            tags: String::new(),
            signed_in,
            can_manage: signed_in,
            name: &suggested,
            error: None,
        },
    )
}

async fn listen_here(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(form): Form<DeviceForm>,
) -> Response {
    let Some(session) = state.auth.session(&headers).await else {
        return Redirect::to("/listen").into_response();
    };
    match state.register(session.user.id, &form, client.https).await {
        Ok(response) => response,
        Err(message) => page(
            StatusCode::UNPROCESSABLE_ENTITY,
            ListenPage {
                device: None,
                tags: String::new(),
                signed_in: true,
                can_manage: true,
                name: &form.name,
                error: Some(message),
            },
        ),
    }
}

async fn use_code(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    Form(form): Form<DeviceForm>,
) -> Response {
    let keys = [format!("code:{}", client.address)];
    let failed = |message: String| {
        page(
            StatusCode::UNPROCESSABLE_ENTITY,
            ListenPage {
                device: None,
                tags: String::new(),
                signed_in: false,
                can_manage: false,
                name: &form.name,
                error: Some(message),
            },
        )
    };
    if let Some(wait) = state.codes.wait(&keys) {
        return failed(format!(
            "Too many tries. Wait {} s and try again.",
            wait.as_secs().max(1)
        ));
    }
    // Check the name before spending the code on it.
    if let Err(error) = crate::store::clean_label(&form.name) {
        return failed(error.to_string());
    }
    let store = state.store.clone();
    let code = form.code.clone();
    let user = tokio::task::spawn_blocking(move || store.redeem_setup_code(&code))
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    let Some(user) = user else {
        state.codes.fail(&keys);
        return failed(format!(
            "That code didn't work. A code works once, for {} minutes.",
            SETUP_CODE_LIFETIME / 60
        ));
    };
    match state.register(user, &form, client.https).await {
        Ok(response) => response,
        Err(message) => failed(format!("{message}. Ask for a new code.")),
    }
}

#[derive(Deserialize)]
struct PageReportBody {
    state: String,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    events: Vec<String>,
}

/// `POST /listen/report`: the page's state (design.md §7: Ready, Needs a
/// tap, or paused from the lock screen), its audio output (§5.2), and
/// diagnostic events, which go to the server log.
async fn report(State(state): State<ListenState>, headers: HeaderMap, body: String) -> Response {
    let Some((device, name)) = state.device(&headers).await else {
        return plain(StatusCode::UNAUTHORIZED, "this browser isn't a device\n");
    };
    let Ok(body) = serde_json::from_str::<PageReportBody>(&body) else {
        return plain(StatusCode::BAD_REQUEST, "expected a JSON page report\n");
    };
    let page_state = match body.state.as_str() {
        "ready" => PageState::Ready,
        "needs_tap" => PageState::NeedsTap,
        "paused" => PageState::Paused,
        _ => return plain(StatusCode::BAD_REQUEST, "unknown state\n"),
    };
    let clean = |text: &str| -> String {
        text.chars()
            .filter(|character| !character.is_control())
            .take(MAXIMUM_EVENT_CHARACTERS)
            .collect()
    };
    for event in body.events.iter().take(MAXIMUM_REPORT_EVENTS) {
        tracing::info!(device = %name, "page: {}", clean(event));
    }
    let output = body
        .output
        .as_deref()
        .map(|output| clean(output).chars().take(128).collect::<String>())
        .filter(|output| !output.is_empty());
    let report = PageReport {
        state: page_state,
        output,
    };
    if state.setup.streams.page_report(device.device).as_ref() != Some(&report) {
        tracing::info!(device = %name, state = ?report.state, "device page state");
    }
    state.setup.streams.set_page_report(device.device, report);
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /listen/offer`: the device's SDP offer, answered with the server's
/// (design.md §6.1a). The SDP itself is never logged.
async fn offer(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some((device, _)) = state.device(&headers).await else {
        return plain(StatusCode::UNAUTHORIZED, "this browser isn't a device\n");
    };
    let is_sdp = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/sdp"));
    if !is_sdp {
        return plain(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send the offer as application/sdp\n",
        );
    }
    let peer: IpAddr = client.address;
    let browser = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .and_then(browser_label);
    let result = state.setup.hub.offer(device.device, body, peer).await;
    if result.is_ok() {
        state.setup.streams.set_browser(device.device, browser);
    }
    match result {
        Ok(answer) => {
            let mut response = (StatusCode::CREATED, answer).into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/sdp"),
            );
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(error @ webrtc::OfferError::Invalid(_)) => {
            plain(StatusCode::BAD_REQUEST, &format!("{error}\n"))
        }
        Err(error) => plain(StatusCode::SERVICE_UNAVAILABLE, &format!("{error}\n")),
    }
}

fn plain(status: StatusCode, text: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        text.to_owned(),
    )
        .into_response()
}

#[derive(Template)]
#[template(path = "add_device.html")]
struct AddDevicePage<'a> {
    code: &'a str,
    /// The listen page's address, for typing the code by hand.
    base: &'a str,
    qr: &'a str,
    minutes: i64,
}

/// "Add a device": a setup code, as a QR code and as text.
async fn add_device(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = match state
        .auth
        .require_session(&headers, client.https, "/")
        .await
    {
        Ok(session) => session,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let user = session.user.id;
    let code = match tokio::task::spawn_blocking(move || store.user(user).create_setup_code()).await
    {
        Ok(Ok(code)) => code,
        _ => return plain(StatusCode::INTERNAL_SERVER_ERROR, "no code was created\n"),
    };
    // The Host header already passed the Host rule.
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let scheme = if client.https { "https" } else { "http" };
    let base = format!("{scheme}://{host}/listen");
    let link = format!("{base}#code={}", code.expose());
    let qr = match qrcode::QrCode::new(link.as_bytes()) {
        Ok(qr) => qr
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(200, 200)
            .quiet_zone(true)
            .build(),
        Err(_) => String::new(),
    };
    let mut response = page(
        StatusCode::OK,
        AddDevicePage {
            code: code.expose(),
            base: &base,
            qr: &qr,
            minutes: SETUP_CODE_LIFETIME / 60,
        },
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
struct RenameForm {
    name: String,
}

#[derive(Deserialize)]
struct TagsForm {
    /// Separated by spaces or commas.
    tags: String,
}

/// Device changes from a signed-in screen; the answer goes back home.
async fn change_device(
    state: &ListenState,
    client: &Client,
    headers: &HeaderMap,
    change: impl FnOnce(&Store, UserId) -> Result<(), StoreError> + Send + 'static,
) -> Response {
    let session = match state.auth.require_session(headers, client.https, "/").await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let user = session.user.id;
    match tokio::task::spawn_blocking(move || change(&store, user)).await {
        Ok(Ok(())) => Redirect::to("/devices").into_response(),
        Ok(Err(error @ StoreError::NotFound(_))) => {
            plain(StatusCode::NOT_FOUND, &format!("{error}\n"))
        }
        Ok(Err(error @ (StoreError::AlreadyExists(_) | StoreError::InvalidName(_) | StoreError::InvalidLabel))) => {
            plain(StatusCode::UNPROCESSABLE_ENTITY, &format!("{error}\n"))
        }
        _ => plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the change wasn't saved\n",
        ),
    }
}

async fn rename(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RenameForm>,
) -> Response {
    let new_name = form.name.trim().to_owned();
    if state.setup.is_output_name(&new_name).await {
        return plain(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("`{new_name}` is the name of an output on the server\n"),
        );
    }
    change_device(&state, &client, &headers, move |store, user| {
        store.user(user).rename_device(&name, &new_name)
    })
    .await
}

async fn retag(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<TagsForm>,
) -> Response {
    let tags: Vec<String> = form
        .tags
        .split(|character: char| character == ',' || character.is_whitespace())
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect();
    change_device(&state, &client, &headers, move |store, user| {
        let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
        store.user(user).set_device_tags(&name, &tags)
    })
    .await
}

/// Remove a device: its credential stops working and its audio sessions end.
async fn remove(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let streams = state.setup.streams.clone();
    change_device(&state, &client, &headers, move |store, user| {
        let scope = store.user(user);
        let id = scope.device(&name)?.id;
        scope.remove_device(&name)?;
        streams.remove(id);
        Ok(())
    })
    .await
}

impl ListenState {
    /// Every device's ID, and every display name in lowercase.
    async fn names_in_use(&self, user: crate::store::UserId) -> (Vec<String>, Vec<String>) {
        let store = self.auth.store.clone();
        let stored = tokio::task::spawn_blocking(move || store.user(user).devices())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let outputs = self.setup.directory.server_outputs(Some(user)).await;
        let mut ids = Vec::new();
        let mut labels = Vec::new();
        for device in stored {
            if device.kind == crate::store::DeviceKind::Browser {
                labels.push(device.label.as_ref().unwrap_or(&device.name).to_lowercase());
                ids.push(device.name);
            }
        }
        for output in outputs {
            labels.push(output.display_name().to_lowercase());
            ids.push(output.name);
        }
        (ids, labels)
    }

    /// The name the Listen form starts with: `<os>-<browser>` from the
    /// User-Agent ("ios-safari"), made unique among the user's devices.
    async fn suggested_name(&self, headers: &HeaderMap, user: crate::store::UserId) -> String {
        let Some(base) = headers
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .and_then(browser_label)
            .map(|label| name_from_label(&label))
        else {
            return String::new();
        };
        let (mut taken, labels) = self.names_in_use(user).await;
        taken.extend(labels);
        unique_name(&base, &taken)
    }
}

/// "Safari on iOS" → "ios-safari".
fn name_from_label(label: &str) -> String {
    let (browser, os) = label.split_once(" on ").unwrap_or((label, ""));
    [os, browser]
        .iter()
        .filter(|part| !part.is_empty())
        .map(|part| part.to_lowercase().replace(' ', "-"))
        .collect::<Vec<_>>()
        .join("-")
}

fn unique_name(base: &str, taken: &[String]) -> String {
    if !taken.iter().any(|name| name == base) {
        return base.to_owned();
    }
    (2..)
        .map(|number| format!("{base}-{number}"))
        .find(|name| !taken.contains(name))
        .expect("a free name")
}

/// "Safari on iOS" from a User-Agent, for the Devices page only (playback
/// never depends on it).
pub(crate) fn browser_label(agent: &str) -> Option<String> {
    let has = |needle: &str| agent.contains(needle);
    let os = if has("iPad") {
        "iPadOS"
    } else if has("iPhone") || has("iPod") {
        "iOS"
    } else if has("Android") {
        "Android"
    } else if has("Windows") {
        "Windows"
    } else if has("Mac OS X") || has("Macintosh") {
        "macOS"
    } else if has("CrOS") {
        "ChromeOS"
    } else if has("Linux") {
        "Linux"
    } else {
        return None;
    };
    let browser = if has("Edg") || has("EdgA/") || has("EdgiOS/") {
        "Edge"
    } else if has("Firefox/") || has("FxiOS/") {
        "Firefox"
    } else if has("OPR/") {
        "Opera"
    } else if has("SamsungBrowser/") {
        "Samsung Internet"
    } else if has("Chrome/") || has("CriOS/") {
        "Chrome"
    } else if has("Safari/") {
        "Safari"
    } else {
        return Some(os.to_owned());
    };
    Some(format!("{browser} on {os}"))
}

#[cfg(test)]
mod label_tests {
    use super::browser_label;

    #[test]
    fn browsers_are_named_for_people() {
        let label = |agent: &str| browser_label(agent).unwrap();
        assert_eq!(
            label(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1"
            ),
            "Safari on iOS"
        );
        assert_eq!(
            label(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0 Mobile/15E148 Safari/604.1"
            ),
            "Chrome on iOS"
        );
        assert_eq!(
            label(
                "Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36 EdgA/131.0"
            ),
            "Edge on Android"
        );
        assert_eq!(
            label(
                "Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36"
            ),
            "Chrome on Android"
        );
        assert_eq!(
            label("Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0"),
            "Firefox on Linux"
        );
        assert_eq!(browser_label("curl/8.0"), None);
    }

    #[test]
    fn a_new_device_is_named_after_its_system_and_browser() {
        use super::{name_from_label, unique_name};
        assert_eq!(name_from_label("Safari on iOS"), "ios-safari");
        assert_eq!(
            name_from_label("Samsung Internet on Android"),
            "android-samsung-internet"
        );
        assert_eq!(name_from_label("Linux"), "linux");
        let taken = ["ios-safari".to_owned(), "ios-safari-2".to_owned()];
        assert_eq!(unique_name("ios-safari", &taken), "ios-safari-3");
        assert_eq!(unique_name("macos-safari", &taken), "macos-safari");
        assert!(crate::config::valid_entry_id("android-samsung-internet"));
    }
}
