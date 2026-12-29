//! Browser devices.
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
    /// What's playing, for the device's own feed.
    pub activity: crate::activity::Activity,
    /// Ends the feeds, so a graceful shutdown doesn't wait on them.
    pub shutdown: tokio_util::sync::CancellationToken,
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
    /// Signed in, the page shows inside the app's shell.
    in_app: Option<super::pages::InApp>,
}

pub fn routes(auth: AuthState, setup: ListenSetup, in_app: Option<super::pages::InApp>) -> Router {
    let state = ListenState {
        store: auth.store.clone(),
        auth,
        setup,
        codes: Arc::new(Throttle::default()),
        in_app,
    };
    let offers = Router::new()
        .route("/listen/offer", post(offer))
        .layer(DefaultBodyLimit::max(webrtc::MAXIMUM_OFFER_BYTES));
    Router::new()
        .route("/listen", get(listen_page))
        .route("/listen/device", post(listen_here))
        .route("/listen/whoami", get(whoami))
        .route("/listen/this-browser", post(this_browser))
        .route("/listen/code", post(use_code))
        .route("/listen/events", get(events))
        .route("/listen/forget", post(forget))
        .route("/listen/bye", post(bye))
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
            .map(|(identity, device)| (identity, device.name))
    }

    async fn device_with_tags(
        &self,
        headers: &HeaderMap,
    ) -> Option<(DeviceIdentity, crate::store::Device)> {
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
            Some((identity, device))
        })
        .await
        .ok()?
    }

    /// Register a browser device for `user`; on success, the device and the
    /// cookie that hands this browser its credential.
    async fn register(
        &self,
        user: UserId,
        form: &DeviceForm,
        https: bool,
    ) -> Result<(crate::store::Device, HeaderValue), String> {
        // What was typed is the display name; the ID is made from it
        // ("Kitchen iPad" → `kitchen-ipad`), unique among the user's devices.
        let label = crate::store::clean_label(&form.name).map_err(|error| error.to_string())?;
        let (ids, labels) = self.names_in_use(user).await;
        let wanted = label.to_lowercase();
        if ids.iter().any(|id| id.to_lowercase() == wanted) || labels.contains(&wanted) {
            return Err(crate::t1("error-device-name-taken", "name", label.clone()));
        }
        let mut used: std::collections::HashSet<String> = ids.into_iter().collect();
        let name = crate::devices::unique_device_alias(&label, used.len() + 1, &mut used);
        let label = (label != name).then_some(label);
        let tags = form.tags.clone();
        let store = self.store.clone();
        let created = tokio::task::spawn_blocking(move || {
            let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
            store
                .user(user)
                .add_named_browser_device(&name, label.as_deref(), &tags)
        })
        .await
        .map_err(|_| crate::t("error-device-not-saved"))?;
        match created {
            Ok((device, credential)) => Ok((device, set_device_cookie(credential.expose(), https))),
            Err(
                error @ (StoreError::AlreadyExists(_)
                | StoreError::InvalidName(_)
                | StoreError::InvalidLabel),
            ) => Err(error.to_string()),
            Err(error) => {
                tracing::warn!(%error, "device not saved");
                Err(crate::t("error-device-not-saved"))
            }
        }
    }
}

#[derive(Template)]
#[template(path = "listen.html")]
struct ListenPage<'a> {
    /// This browser, once it is a device.
    device: Option<DeviceView>,
    /// Signed in, so "Listen on this device" works without a code.
    signed_in: bool,
    /// Signed in, so the admin pages are a link away ("Manage").
    can_manage: bool,
    /// The name field's value.
    name: &'a str,
    /// The user's tags, offered on the pairing form.
    known_tags: Vec<String>,
    /// Show the code form rather than sign-in.
    with_code: bool,
    /// The only user: sign-in asks just for the password.
    account: Option<String>,
    error: Option<String>,
}

impl ListenPage<'_> {
    fn form(signed_in: bool, name: &str, error: Option<String>) -> ListenPage<'_> {
        ListenPage {
            device: None,
            signed_in,
            can_manage: signed_in,
            name,
            known_tags: Vec::new(),
            with_code: !signed_in,
            account: None,
            error,
        }
    }
}

/// What the listening page shows about its own device.
pub struct DeviceView {
    pub id: String,
    pub label: String,
    pub tags: Vec<String>,
    pub added: i64,
    /// The address this page was loaded from ("server 192.168.1.20").
    pub server: String,
    /// "Safari on iOS", from this request.
    pub browser: String,
}

struct DeviceForm {
    name: String,
    code: String,
    tags: Vec<String>,
}

impl DeviceForm {
    /// From `name=…&code=…&tags=a&tags=b` (tags repeat).
    fn from_pairs(pairs: Vec<(String, String)>) -> Self {
        let mut form = Self {
            name: String::new(),
            code: String::new(),
            tags: Vec::new(),
        };
        for (key, value) in pairs {
            match key.as_str() {
                "name" => form.name = value,
                "code" => form.code = value,
                "tags" if !form.tags.contains(&value) => form.tags.push(value),
                _ => {}
            }
        }
        form
    }
}

#[derive(Deserialize)]
struct ListenQuery {
    #[serde(default)]
    error: String,
    #[serde(default)]
    seconds: u64,
    /// `code`: open on the code form.
    #[serde(default)]
    with: String,
}

async fn listen_page(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    axum::extract::Query(query): axum::extract::Query<ListenQuery>,
    headers: HeaderMap,
) -> Response {
    // From the app's shell (htmx), only the view inside the shell can be
    // swapped in; the forms load as a page of their own.
    if headers.contains_key("hx-request") {
        let inside = state.in_app.is_some()
            && state.auth.session(&headers).await.is_some()
            && state.device(&headers).await.is_some();
        if !inside {
            return ([("hx-redirect", "/listen")], StatusCode::OK).into_response();
        }
    }
    if let Some((_, device)) = state.device_with_tags(&headers).await {
        let session = state.auth.session(&headers).await;
        let can_manage = session.is_some();
        let server = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let view = DeviceView {
            label: device.label.clone().unwrap_or_else(|| device.name.clone()),
            id: device.name,
            tags: device.tags,
            added: device.created_at,
            server,
            browser: headers
                .get(header::USER_AGENT)
                .and_then(|value| value.to_str().ok())
                .and_then(browser_label)
                .unwrap_or_else(|| "This browser".into()),
        };
        if let (Some(session), Some(in_app)) = (&session, &state.in_app) {
            return in_app.listen(session.user.id, view, &headers).await;
        }
        return page(
            StatusCode::OK,
            ListenPage {
                device: Some(view),
                signed_in: can_manage,
                can_manage,
                name: "",
                known_tags: Vec::new(),
                with_code: false,
                account: None,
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
    let Some(session) = session else {
        // Sign in, or use a code (ListenSignIn board).
        let error = match query.error.as_str() {
            "signin" => Some(crate::t("error-wrong-password-only")),
            "wait" => Some(crate::t1("error-too-many", "seconds", query.seconds.max(1))),
            _ => None,
        };
        let mut view = ListenPage::form(false, "", error);
        view.with_code = query.with == "code";
        view.account = state.auth.only_user().await;
        if view.account.is_none() && query.error == "signin" {
            view.error = Some(crate::t("error-wrong-user-or-password"));
        }
        return page(StatusCode::OK, view);
    };
    let user = session.user.id;
    let suggested = state.suggested_name(&headers, user).await;
    let mut view = ListenPage::form(true, &suggested, None);
    view.known_tags = state.known_tags(user).await;
    page(StatusCode::OK, view)
}

async fn listen_here(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let form = DeviceForm::from_pairs(pairs);
    let Some(session) = state.auth.session(&headers).await else {
        return Redirect::to("/listen").into_response();
    };
    let user = session.user.id;
    match state.register(user, &form, client.https).await {
        Ok((_, cookie)) => with_cookie(Redirect::to("/listen").into_response(), cookie),
        Err(message) => {
            let mut view = ListenPage::form(true, &form.name, Some(message));
            view.known_tags = state.known_tags(user).await;
            page(StatusCode::UNPROCESSABLE_ENTITY, view)
        }
    }
}

async fn use_code(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let form = DeviceForm::from_pairs(pairs);
    let keys = [format!("code:{}", client.address)];
    let failed = |message: String| {
        page(
            StatusCode::UNPROCESSABLE_ENTITY,
            ListenPage::form(false, &form.name, Some(message)),
        )
    };
    if let Some(wait) = state.codes.wait(&keys) {
        return failed(crate::t1(
            "error-code-wait",
            "seconds",
            wait.as_secs().max(1),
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
        return failed(crate::t1("error-code", "minutes", SETUP_CODE_LIFETIME / 60));
    };
    // A code doesn't choose tags; that's done on Devices.
    let untagged = DeviceForm {
        name: form.name.clone(),
        code: String::new(),
        tags: Vec::new(),
    };
    match state.register(user, &untagged, client.https).await {
        Ok((_, cookie)) => with_cookie(Redirect::to("/listen").into_response(), cookie),
        Err(message) => failed(format!("{message}. Ask for a new code.")),
    }
}

fn with_cookie(mut response: Response, cookie: HeaderValue) -> Response {
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response
}

/// This browser as the signed-in pages see it (`GET /listen/whoami`). The
/// device cookie reaches only `/listen/*`, so the shell's script asks here.
#[derive(serde::Serialize)]
struct Whoami {
    /// The ID agents use.
    id: String,
    /// The store's key, for Devices' `/browsers/{key}`.
    key: i64,
    name: String,
    enabled: bool,
}

impl Whoami {
    fn of(device: crate::store::Device) -> Self {
        Self {
            name: device.label.clone().unwrap_or_else(|| device.name.clone()),
            key: device.id,
            id: device.name,
            enabled: device.enabled,
        }
    }
}

fn json(status: StatusCode, body: &impl serde::Serialize) -> Response {
    let mut response = (status, serde_json::to_string(body).unwrap_or_default()).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// 200 with the device; 204 when this browser isn't one.
async fn whoami(State(state): State<ListenState>, headers: HeaderMap) -> Response {
    match state.device_with_tags(&headers).await {
        Some((_, device)) => json(StatusCode::OK, &Whoami::of(device)),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

/// `POST /listen/this-browser`: Devices' "This browser" switch, the first
/// time. Signed in, the browser becomes a device at once, named after the
/// browser ("Firefox on Linux"); switching it on again later is an ordinary
/// device switch.
async fn this_browser(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let session = match state
        .auth
        .require_session(&headers, client.https, "/devices")
        .await
    {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Some((_, device)) = state.device_with_tags(&headers).await {
        return json(StatusCode::OK, &Whoami::of(device));
    }
    let user = session.user.id;
    let base = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .and_then(browser_label)
        .unwrap_or_else(|| "This browser".into());
    let (ids, labels) = state.names_in_use(user).await;
    let taken = |label: &str| {
        let wanted = label.to_lowercase();
        labels.contains(&wanted) || ids.iter().any(|id| id.to_lowercase() == wanted)
    };
    let label = (1..)
        .map(|number| {
            if number == 1 {
                base.clone()
            } else {
                format!("{base} {number}")
            }
        })
        .find(|label| !taken(label))
        .expect("a free name");
    let form = DeviceForm {
        name: label,
        code: String::new(),
        tags: Vec::new(),
    };
    match state.register(user, &form, client.https).await {
        Ok((device, cookie)) => with_cookie(json(StatusCode::CREATED, &Whoami::of(device)), cookie),
        Err(message) => plain(StatusCode::UNPROCESSABLE_ENTITY, &format!("{message}\n")),
    }
}

/// `GET /listen/events`: what this device is playing now, for "Show what's
/// said" (ListenPlaying board). Text is sent only while the item plays and
/// only with `?text=1`; nothing is kept here.
async fn events(
    State(state): State<ListenState>,
    axum::extract::Query(query): axum::extract::Query<EventsQuery>,
    headers: HeaderMap,
) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    let Some((identity, device)) = state.device_with_tags(&headers).await else {
        return plain(StatusCode::UNAUTHORIZED, "this browser isn't a device\n");
    };
    let with_text = query.text == "1";
    let activity = state.setup.activity.clone();
    let mut changes = activity.subscribe();
    let shutdown = state.setup.shutdown.clone();
    let store = state.store.clone();
    let directory = state.setup.directory.clone();
    let stream = super::pages::feed(move |sender| async move {
        let mut shown: Option<String> = None;
        let mut first = true;
        loop {
            let playing = activity.live(None).into_iter().find(|item| {
                item.state == crate::playback::PlaybackState::Playing
                    && item.devices.contains(&device.name)
            });
            let now = match playing {
                None => serde_json::json!({ "id": null }),
                Some(item) => {
                    let agent = agent_name(&store, identity.user, &item.agent).await;
                    let also =
                        other_devices(&store, &directory, identity.user, &item, &device.name).await;
                    serde_json::json!({
                        "id": item.id.to_string(),
                        "agent": agent,
                        "line": now_line(&item, with_text),
                        "also": also,
                    })
                }
            };
            let text = now.to_string();
            if first || shown.as_deref() != Some(text.as_str()) {
                first = false;
                if sender
                    .send(Event::default().event("now").data(&text))
                    .await
                    .is_err()
                {
                    break;
                }
                shown = Some(text);
            }
            tokio::select! {
                () = shutdown.cancelled() => break,
                change = changes.recv() => {
                    if matches!(change, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    while changes.try_recv().is_ok() {}
                }
            }
        }
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    text: String,
}

/// The line the phone shows for what it's playing.
/// The other devices an item plays on, by their display names.
async fn other_devices(
    store: &Arc<Store>,
    directory: &crate::devices::DeviceDirectory,
    user: UserId,
    item: &crate::activity::ActivityItem,
    here: &str,
) -> Vec<String> {
    let names: Vec<String> = item
        .devices
        .iter()
        .filter(|name| *name != here)
        .cloned()
        .collect();
    if names.is_empty() {
        return names;
    }
    let outputs = directory.server_outputs(Some(user)).await;
    let store = store.clone();
    let browsers =
        tokio::task::spawn_blocking(move || store.user(user).devices().unwrap_or_default())
            .await
            .unwrap_or_default();
    names
        .into_iter()
        .map(|name| {
            browsers
                .iter()
                .find(|device| device.name == name)
                .and_then(|device| device.label.clone())
                .or_else(|| {
                    outputs
                        .iter()
                        .find(|output| output.name == name)
                        .and_then(|output| output.label.clone())
                })
                .unwrap_or(name)
        })
        .collect()
}

fn now_line(item: &crate::activity::ActivityItem, with_text: bool) -> String {
    use crate::activity::ActivityKind;
    match item.kind {
        ActivityKind::Speech => match item.text.as_deref().filter(|_| with_text) {
            Some(text) => crate::t1("quote-text", "text", text.to_owned()),
            None => crate::t("quote-speech"),
        },
        ActivityKind::Cue => crate::t1(
            "quote-sound",
            "name",
            item.text.as_deref().unwrap_or("cue").to_owned(),
        ),
        ActivityKind::Audio => crate::t("quote-audio"),
    }
}

async fn agent_name(store: &Arc<Store>, user: UserId, agent: &crate::activity::AgentRef) -> String {
    use crate::activity::AgentRef;
    match agent {
        AgentRef::Token(id) => {
            let (store, id) = (store.clone(), *id);
            tokio::task::spawn_blocking(move || {
                // As the admin pages name them.
                store
                    .user(user)
                    .tokens()
                    .ok()?
                    .into_iter()
                    .find(|token| token.id == id)
                    .map(|token| token.name)
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| crate::t("agent-removed"))
        }
        AgentRef::Client(Some(name)) => crate::t1("agent-no-key", "name", name.to_string()),
        AgentRef::Client(None) => crate::t("agent-without-key"),
    }
}

/// `POST /listen/forget`: "Remove this device", from the device itself.
async fn forget(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
) -> Response {
    let Some((identity, device)) = state.device_with_tags(&headers).await else {
        return Redirect::to("/listen").into_response();
    };
    let store = state.store.clone();
    let removed =
        tokio::task::spawn_blocking(move || store.user(identity.user).remove_device(&device.name))
            .await;
    if !matches!(removed, Ok(Ok(()))) {
        return plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the device wasn't removed\n",
        );
    }
    state.setup.streams.remove(identity.device);
    let mut response = Redirect::to("/listen").into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, clear_device_cookie(client.https));
    response
}

fn clear_device_cookie(https: bool) -> HeaderValue {
    let (name, secure) = if https {
        (SECURE_DEVICE_COOKIE, "; Secure")
    } else {
        (DEVICE_COOKIE, "")
    };
    HeaderValue::from_str(&format!(
        "{name}=; Path=/listen; HttpOnly; SameSite=Strict{secure}; Max-Age=0"
    ))
    .expect("ASCII")
}

#[derive(Deserialize)]
struct PageReportBody {
    state: String,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    events: Vec<String>,
}

/// `POST /listen/report`: the page's state (Ready, Needs a
/// tap, or paused from the lock screen), its audio output, and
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

/// `POST /listen/bye`: the page is closing; the session it names (from
/// the offer's `x-session`) ends now, so the device shows as offline at
/// once. Sent as a beacon, so the body is plain text.
async fn bye(State(state): State<ListenState>, headers: HeaderMap, body: String) -> Response {
    let Some((device, _)) = state.device(&headers).await else {
        return plain(StatusCode::UNAUTHORIZED, "this browser isn't a device\n");
    };
    let Ok(session) = body.trim().parse::<u64>() else {
        return plain(StatusCode::BAD_REQUEST, "expected a session number\n");
    };
    state.setup.hub.close(device.device, session);
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /listen/offer`: the device's SDP offer, answered with the server's
/// SDP answer. The SDP itself is never logged.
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
            let mut response = (StatusCode::CREATED, answer.sdp).into_response();
            let headers = response.headers_mut();
            headers.insert("x-session", HeaderValue::from(answer.session));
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
    /// Where Done goes: the page Add was pressed on.
    done: &'static str,
}

/// The same code for the Connect device pop-up.
#[derive(Template)]
#[template(path = "fragments/pairing.html")]
struct PairingFragment<'a> {
    code: &'a str,
    base: &'a str,
    qr: &'a str,
    minutes: i64,
}

#[derive(serde::Deserialize, Default)]
struct AddDeviceForm {
    /// "devices" when Add was pressed on Devices, "dialog" from the
    /// Connect device pop-up; else Activity.
    #[serde(default)]
    from: String,
}

/// "Add a device": a setup code, as a QR code and as text.
async fn add_device(
    State(state): State<ListenState>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    axum::extract::Form(form): axum::extract::Form<AddDeviceForm>,
) -> Response {
    let done = if form.from == "devices" {
        "/devices"
    } else {
        "/"
    };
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
    let mut response = if form.from == "dialog" {
        // Connect device, in its pop-up: only the code.
        page(
            StatusCode::OK,
            PairingFragment {
                code: code.expose(),
                base: &base,
                qr: &qr,
                minutes: SETUP_CODE_LIFETIME / 60,
            },
        )
    } else {
        page(
            StatusCode::OK,
            AddDevicePage {
                done,
                code: code.expose(),
                base: &base,
                qr: &qr,
                minutes: SETUP_CODE_LIFETIME / 60,
            },
        )
    };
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
        Ok(Err(
            error @ (StoreError::AlreadyExists(_)
            | StoreError::InvalidName(_)
            | StoreError::InvalidLabel),
        )) => plain(StatusCode::UNPROCESSABLE_ENTITY, &format!("{error}\n")),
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

    /// The tags on the user's devices, for the pairing form.
    async fn known_tags(&self, user: UserId) -> Vec<String> {
        let store = self.auth.store.clone();
        let mut tags: Vec<String> = tokio::task::spawn_blocking(move || store.user(user).devices())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
            .into_iter()
            .flat_map(|device| device.tags)
            .collect();
        tags.sort();
        tags.dedup();
        tags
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
