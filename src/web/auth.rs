//! Signing in to the web UI (security-model.md §6, §6.1).
//!
//! - First run creates a passwordless owner. While that's the only user and
//!   it has no password, every browser is signed in without a prompt.
//! - A session is a random `ask_session_` secret in an `HttpOnly`,
//!   `SameSite=Strict` cookie (`Secure`, and the `__Host-` name, over HTTPS);
//!   the store keeps only its hash. It renews itself while used and ends
//!   after [`SESSION_IDLE`] without use, on sign-out, or when a password is
//!   set.
//! - Failed sign-ins slow down per account and per address, with no lockout,
//!   and only a few password checks run at once.
//! - CSRF is covered by `SameSite=Strict` plus the `Origin` guard.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use askama::Template;
use axum::{
    Form,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use tokio::sync::Semaphore;

use super::Client;
use crate::{
    accounts::{MAXIMUM_PASSWORD_BYTES, hash_password, verify_password},
    store::{Session, Store},
};

pub const SESSION_IDLE: i64 = 30 * 24 * 60 * 60;
/// The cookie outlives any server-side session (400 days is the browser
/// cap); the server decides when a session ends.
const COOKIE_MAX_AGE: i64 = 400 * 24 * 60 * 60;

const COOKIE: &str = "ask_session";
const SECURE_COOKIE: &str = "__Host-ask_session";
/// Failures allowed before delays start.
const FREE_FAILURES: u32 = 3;
const MAXIMUM_DELAY: Duration = Duration::from_secs(60);
const MAXIMUM_TRACKED: usize = 10_000;
/// Argon2id takes about 19 MiB and tens of milliseconds per check.
const CONCURRENT_PASSWORD_CHECKS: usize = 2;

#[derive(Clone)]
pub struct AuthState {
    pub store: Arc<Store>,
    throttle: Arc<Throttle>,
    checks: Arc<Semaphore>,
}

impl AuthState {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            throttle: Arc::new(Throttle::default()),
            checks: Arc::new(Semaphore::new(CONCURRENT_PASSWORD_CHECKS)),
        }
    }

    /// Start a session without a password, if the server allows that now
    /// (one user, no password). Returns the cookie secret.
    pub(crate) async fn automatic_session(&self, headers: &HeaderMap) -> Option<String> {
        let store = self.store.clone();
        let browser = browser_of(headers);
        tokio::task::spawn_blocking(move || {
            let user = store.automatic_sign_in().ok()??;
            store
                .create_session_on(user.id, SESSION_IDLE, browser.as_deref())
                .ok()
                .map(|secret| secret.expose().to_owned())
        })
        .await
        .ok()?
    }

    /// The only user's name, while there is one user: the sign-in forms
    /// then ask only for the password.
    pub(crate) async fn only_user(&self) -> Option<String> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.only_user())
            .await
            .ok()?
            .ok()?
            .map(|user| user.name)
    }

    /// Whether signing in needs a password right now.
    pub(crate) async fn needs_password(&self) -> bool {
        let store = self.store.clone();
        !matches!(
            tokio::task::spawn_blocking(move || store.automatic_sign_in()).await,
            Ok(Ok(Some(_)))
        )
    }

    /// The session for a page request, or the response to send instead:
    /// back to the same page with a new cookie when no password is needed,
    /// else to the sign-in page.
    // A handler returns the response as is; boxing it would gain nothing.
    #[allow(clippy::result_large_err)]
    pub async fn require_session(
        &self,
        headers: &HeaderMap,
        https: bool,
        path: &str,
    ) -> Result<Session, Response> {
        if let Some(session) = self.session(headers).await {
            return Ok(session);
        }
        Err(match self.automatic_session(headers).await {
            Some(secret) => signed_in_redirect(path, &secret, https),
            None => Redirect::to("/login").into_response(),
        })
    }

    /// Check a signed-in user's password before a sensitive change
    /// (Settings › Account), rate-limited like signing in. `Err` is how
    /// long to wait.
    pub(crate) async fn check_password(
        &self,
        name: &str,
        password: String,
        address: IpAddr,
    ) -> Result<bool, Duration> {
        let keys = throttle_keys(name, address);
        if let Some(wait) = self.throttle.wait(&keys) {
            return Err(wait);
        }
        let Ok(_permit) = self.checks.clone().acquire_owned().await else {
            return Ok(false);
        };
        let store = self.store.clone();
        let name = name.to_owned();
        let matches = tokio::task::spawn_blocking(move || {
            let stored = store
                .user_with_password(&name)
                .ok()
                .flatten()
                .and_then(|(_, hash)| hash);
            stored.is_some_and(|stored| {
                password.len() <= MAXIMUM_PASSWORD_BYTES && verify_password(&password, &stored)
            })
        })
        .await
        .unwrap_or(false);
        if matches {
            self.throttle.succeed(&keys);
        } else {
            self.throttle.fail(&keys);
        }
        Ok(matches)
    }

    /// The signed-in session behind the request's cookie, if any.
    pub async fn session(&self, headers: &HeaderMap) -> Option<Session> {
        let secret = session_cookie(headers)?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.session(&secret, SESSION_IDLE))
            .await
            .ok()?
            .ok()?
    }
}

/// "Firefox on Linux", from the request's User-Agent, for the signed-in list.
pub(crate) fn browser_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .and_then(super::listen::browser_label)
}

/// The cookie's session secret, if any.
pub(crate) fn session_secret(headers: &HeaderMap) -> Option<String> {
    session_cookie(headers)
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SECURE_COOKIE || *name == COOKIE)
        .map(|(_, value)| value.to_owned())
}

pub(crate) fn set_cookie(secret: &str, https: bool) -> HeaderValue {
    let value = if https {
        format!(
            "{SECURE_COOKIE}={secret}; Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age={COOKIE_MAX_AGE}"
        )
    } else {
        format!("{COOKIE}={secret}; Path=/; HttpOnly; SameSite=Strict; Max-Age={COOKIE_MAX_AGE}")
    };
    HeaderValue::from_str(&value).expect("session secrets are ASCII")
}

fn signed_in_redirect(to: &str, secret: &str, https: bool) -> Response {
    let mut response = Redirect::to(to).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, set_cookie(secret, https));
    response
}

fn clear_cookie(https: bool) -> HeaderValue {
    HeaderValue::from_static(if https {
        "__Host-ask_session=; Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age=0"
    } else {
        "ask_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
    })
}

/// Failed sign-ins per key (an account name or an address), with increasing
/// delays after a few free tries: 1 s, 2 s, 4 s … up to a minute. Never a
/// lockout, so a guesser can't keep the owner out for long.
#[derive(Default)]
pub(crate) struct Throttle {
    entries: Mutex<HashMap<String, Failures>>,
}

struct Failures {
    count: u32,
    blocked_until: Instant,
}

impl Throttle {
    /// How long until any of these keys may try again.
    pub(crate) fn wait(&self, keys: &[String]) -> Option<Duration> {
        let now = Instant::now();
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        keys.iter()
            .filter_map(|key| entries.get(key))
            .map(|failures| failures.blocked_until.saturating_duration_since(now))
            .filter(|wait| !wait.is_zero())
            .max()
    }

    pub(crate) fn fail(&self, keys: &[String]) {
        let now = Instant::now();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if entries.len() >= MAXIMUM_TRACKED {
            entries.retain(|_, failures| failures.blocked_until > now);
            if entries.len() >= MAXIMUM_TRACKED {
                // Still full: forget the oldest-blocked half rather than grow.
                let mut ends: Vec<Instant> = entries
                    .values()
                    .map(|failures| failures.blocked_until)
                    .collect();
                ends.sort();
                let cutoff = ends[ends.len() / 2];
                entries.retain(|_, failures| failures.blocked_until > cutoff);
            }
        }
        for key in keys {
            let failures = entries.entry(key.clone()).or_insert(Failures {
                count: 0,
                blocked_until: now,
            });
            failures.count += 1;
            if failures.count > FREE_FAILURES {
                let exponent = (failures.count - FREE_FAILURES - 1).min(6);
                failures.blocked_until =
                    now + Duration::from_secs(1 << exponent).min(MAXIMUM_DELAY);
            }
        }
    }

    fn succeed(&self, keys: &[String]) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for key in keys {
            entries.remove(key);
        }
    }
}

fn throttle_keys(name: &str, address: IpAddr) -> Vec<String> {
    vec![
        format!("name:{}", name.to_ascii_lowercase()),
        format!("address:{address}"),
    ]
}

/// A hash to verify against when the name doesn't exist, so the response
/// time doesn't reveal which names do.
fn decoy_hash() -> &'static str {
    static DECOY: OnceLock<String> = OnceLock::new();
    DECOY.get_or_init(|| {
        hash_password("decoy password, never valid").expect("the decoy password is valid")
    })
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage<'a> {
    name: &'a str,
    /// The only user: no username field, just the password.
    account: Option<String>,
    error: Option<String>,
}

pub(crate) fn page(status: StatusCode, template: impl Template) -> Response {
    match template.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "page failed to render\n").into_response(),
    }
}

pub async fn login_page(
    State(auth): State<AuthState>,
    axum::Extension(client): axum::Extension<Client>,
    headers: HeaderMap,
) -> Response {
    if auth.session(&headers).await.is_some() {
        return Redirect::to("/").into_response();
    }
    if let Some(secret) = auth.automatic_session(&headers).await {
        return signed_in_redirect("/", &secret, client.https);
    }
    page(
        StatusCode::OK,
        LoginPage {
            name: "",
            account: auth.only_user().await,
            error: None,
        },
    )
}

#[derive(Deserialize)]
pub struct LoginForm {
    /// Not asked while there is one user.
    #[serde(default)]
    name: String,
    password: String,
    /// `/listen` when signing in from the phone page; back there after.
    #[serde(default)]
    next: String,
}

pub async fn login(
    State(auth): State<AuthState>,
    axum::Extension(client): axum::Extension<Client>,
    headers: HeaderMap,
    Form(mut form): Form<LoginForm>,
) -> Response {
    let browser = browser_of(&headers);
    let account = auth.only_user().await;
    if let Some(only) = &account {
        form.name = only.clone();
    }
    let keys = throttle_keys(&form.name, client.address);
    let from_listen = form.next == "/listen";
    if let Some(wait) = auth.throttle.wait(&keys) {
        let seconds = wait.as_secs().max(1);
        if from_listen {
            return Redirect::to(&format!("/listen?error=wait&seconds={seconds}")).into_response();
        }
        let mut response = page(
            StatusCode::TOO_MANY_REQUESTS,
            LoginPage {
                name: &form.name,
                account: account.clone(),
                error: Some(format!("Too many attempts. Try again in {seconds} s.")),
            },
        );
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        return response;
    }

    let Ok(_permit) = auth.checks.clone().acquire_owned().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, "shutting down\n").into_response();
    };
    let store = auth.store.clone();
    let name = form.name.clone();
    let password = form.password;
    let checked = tokio::task::spawn_blocking(move || {
        let found = store.user_with_password(&name).ok().flatten();
        let stored = found
            .as_ref()
            .and_then(|(_, hash)| hash.clone())
            .unwrap_or_else(|| decoy_hash().to_owned());
        let matches =
            password.len() <= MAXIMUM_PASSWORD_BYTES && verify_password(&password, &stored);
        match found {
            Some((user, Some(_))) if matches => store
                .create_session_on(user.id, SESSION_IDLE, browser.as_deref())
                .ok()
                .map(|secret| secret.expose().to_owned()),
            _ => {
                let _ = store.record(
                    None,
                    "web",
                    "session.refused",
                    &name.chars().take(64).collect::<String>(),
                );
                None
            }
        }
    })
    .await
    .ok()
    .flatten();

    match checked {
        Some(secret) => {
            auth.throttle.succeed(&keys);
            let mut response =
                Redirect::to(if from_listen { "/listen" } else { "/" }).into_response();
            response
                .headers_mut()
                .insert(header::SET_COOKIE, set_cookie(&secret, client.https));
            response
        }
        None if from_listen => {
            auth.throttle.fail(&keys);
            Redirect::to("/listen?error=signin").into_response()
        }
        None => {
            auth.throttle.fail(&keys);
            page(
                StatusCode::UNAUTHORIZED,
                LoginPage {
                    name: &form.name,
                    account: account.clone(),
                    error: Some(if account.is_some() {
                        "Wrong password.".into()
                    } else {
                        "Wrong username or password.".into()
                    }),
                },
            )
        }
    }
}

pub async fn logout(
    State(auth): State<AuthState>,
    axum::Extension(client): axum::Extension<Client>,
    headers: HeaderMap,
) -> Response {
    if let Some(secret) = session_cookie(&headers) {
        let store = auth.store.clone();
        let _ = tokio::task::spawn_blocking(move || store.end_session(&secret)).await;
    }
    let mut response = Redirect::to("/login").into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, clear_cookie(client.https));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_start_after_free_tries_grow_and_cap() {
        let throttle = Throttle::default();
        let keys = vec!["name:admin".to_owned()];
        for _ in 0..FREE_FAILURES {
            throttle.fail(&keys);
            assert!(throttle.wait(&keys).is_none());
        }
        throttle.fail(&keys);
        let first = throttle.wait(&keys).unwrap();
        assert!(first <= Duration::from_secs(1) && first > Duration::from_millis(500));
        throttle.fail(&keys);
        assert!(throttle.wait(&keys).unwrap() > Duration::from_secs(1));
        for _ in 0..20 {
            throttle.fail(&keys);
        }
        assert!(throttle.wait(&keys).unwrap() <= MAXIMUM_DELAY);
        throttle.succeed(&keys);
        assert!(throttle.wait(&keys).is_none());
    }

    #[test]
    fn per_address_and_per_name_keys_are_both_checked() {
        let throttle = Throttle::default();
        let address: IpAddr = "192.168.1.30".parse().unwrap();
        for _ in 0..=FREE_FAILURES {
            throttle.fail(&throttle_keys("admin", address));
        }
        // Another name from the same address is slowed too, and so is the
        // same name (any case) from elsewhere.
        assert!(throttle.wait(&throttle_keys("other", address)).is_some());
        assert!(
            throttle
                .wait(&throttle_keys("ADMIN", "10.0.0.9".parse().unwrap()))
                .is_some()
        );
        assert!(
            throttle
                .wait(&throttle_keys("other", "10.0.0.9".parse().unwrap()))
                .is_none()
        );
    }

    #[test]
    fn cookies_are_http_only_strict_and_secure_over_https() {
        let plain = set_cookie("ask_session_x", false);
        let plain = plain.to_str().unwrap();
        assert!(plain.starts_with("ask_session=ask_session_x;"));
        assert!(plain.contains("HttpOnly") && plain.contains("SameSite=Strict"));
        assert!(!plain.contains("Secure"));
        let secure = set_cookie("ask_session_x", true);
        let secure = secure.to_str().unwrap();
        assert!(secure.starts_with("__Host-ask_session=") && secure.contains("; Secure"));

        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "theme=dark; ask_session=ask_session_abc".parse().unwrap(),
        );
        assert_eq!(session_cookie(&headers).as_deref(), Some("ask_session_abc"));
    }
}
