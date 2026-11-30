//! The web server's request guards and router (security-model.md §5, §5.1, §12).
//!
//! Every request passes, in order:
//! 1. **client resolution:** the peer address, or the forwarded client when the
//!    peer is a trusted proxy (loopback, or `--trusted-proxy`);
//! 2. **the `Host` rule:** `localhost`, any IP literal, or a `--public-name`;
//!    anything else gets 421. DNS rebinding always arrives with a domain name,
//!    so IP literals are safe to accept, and wildcard binds need no list of
//!    interface addresses;
//! 3. **the `Origin` rule** for state-changing requests and `/mcp`;
//! 4. **security headers** on every response, and no CORS.

pub mod auth;
pub mod webrtc;

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use axum::{
    Router,
    extract::{ConnectInfo, DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::{
    net::{IpNet, PublicName, split_authority},
    store::{AgentIdentity, GuestIdentity, Store},
};

/// Request bodies for `/mcp` and `/api` (security-model.md §12).
pub const MAXIMUM_BODY_BYTES: usize = 128 * 1024;

/// The policy is strict enough that pages can't run inline script or load
/// anything from elsewhere. `blob:` media is the page-generated keep-alive.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
    style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; \
    media-src 'self' blob:; manifest-src 'self'; base-uri 'none'; form-action 'self'; \
    frame-ancestors 'none'";

/// Settings the guards need, fixed at startup.
#[derive(Clone, Debug, Default)]
pub struct WebPolicy {
    pub public_names: Vec<PublicName>,
    pub trusted_proxies: Vec<IpNet>,
    /// Whether this server terminates TLS itself (phase 3).
    pub tls: bool,
}

/// Who sent a request, after forwarded headers from trusted proxies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Client {
    pub address: IpAddr,
    pub https: bool,
}

impl WebPolicy {
    fn trusts(&self, address: IpAddr) -> bool {
        let address = match address {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
            v4 => v4,
        };
        address.is_loopback()
            || self
                .trusted_proxies
                .iter()
                .any(|block| block.contains(address))
    }

    /// The client is the rightmost `X-Forwarded-For` entry that isn't itself
    /// a trusted proxy: entries further left can be written by the client.
    /// Forwarded headers from an untrusted peer are ignored entirely.
    pub fn client(&self, peer: SocketAddr, headers: &HeaderMap) -> Client {
        let direct = Client {
            address: peer.ip(),
            https: self.tls,
        };
        if !self.trusts(peer.ip()) {
            return direct;
        }
        let mut hops = Vec::new();
        for value in headers.get_all("x-forwarded-for") {
            let Ok(value) = value.to_str() else {
                return direct;
            };
            for entry in value.split(',') {
                match parse_forwarded_address(entry.trim()) {
                    Some(address) => hops.push(address),
                    None => return direct,
                }
            }
        }
        let address = hops
            .iter()
            .rev()
            .copied()
            .find(|hop| !self.trusts(*hop))
            .or_else(|| hops.first().copied())
            .unwrap_or(peer.ip());
        // The proxy nearest to us appends last, so its value is the last one.
        let https = headers
            .get_all("x-forwarded-proto")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .next_back()
            .map_or(self.tls, |proto| proto.eq_ignore_ascii_case("https"));
        Client { address, https }
    }

    /// The `Host` rule: `localhost`, an IP literal, or a public name.
    pub fn host_allowed(&self, host: &str) -> bool {
        let Some(authority) = split_authority(host) else {
            return false;
        };
        authority.host == "localhost"
            || authority.host.parse::<IpAddr>().is_ok()
            || self.public_names.iter().any(|name| {
                name.host == authority.host
                    && name.port.is_none_or(|port| Some(port) == authority.port)
            })
    }

    /// The `Origin` rule: the request's own origin, or a public name. `null`
    /// and anything unparsable are refused.
    pub fn origin_allowed(&self, origin: &str, host: &str, client: Client) -> bool {
        let (https, rest) = if let Some(rest) = origin.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = origin.strip_prefix("http://") {
            (false, rest)
        } else {
            return false;
        };
        let Some(origin) = split_authority(rest) else {
            return false;
        };
        let default_port = |https: bool| if https { 443 } else { 80 };
        if let Some(own) = split_authority(host)
            && own.host == origin.host
            && https == client.https
            && own.port.unwrap_or(default_port(https)) == origin.port.unwrap_or(default_port(https))
        {
            return true;
        }
        self.public_names.iter().any(|name| {
            name.host == origin.host
                && name.https.is_none_or(|scheme| scheme == https)
                && name.port.unwrap_or(default_port(https))
                    == origin.port.unwrap_or(default_port(https))
        })
    }
}

fn parse_forwarded_address(entry: &str) -> Option<IpAddr> {
    if let Ok(address) = entry.parse::<IpAddr>() {
        return Some(address);
    }
    // Some proxies append a port: `203.0.113.7:51234` or `[2001:db8::1]:51234`.
    entry.parse::<SocketAddr>().ok().map(|address| address.ip())
}

fn refuse(status: StatusCode, message: &'static str) -> Response {
    (status, message).into_response()
}

#[derive(Clone)]
struct GuardState {
    policy: Arc<WebPolicy>,
}

/// Steps 1–3 for every request; the resolved [`Client`] is attached for
/// handlers.
async fn guard(State(state): State<GuardState>, mut request: Request, next: Next) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    let client = state.policy.client(peer, request.headers());
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if !state.policy.host_allowed(&host) {
        return refuse(
            StatusCode::MISDIRECTED_REQUEST,
            "unknown host name; add it with --public-name\n",
        );
    }
    let is_mcp = request.uri().path() == "/mcp" || request.uri().path().starts_with("/mcp/");
    let changes_state = !matches!(*request.method(), Method::GET | Method::HEAD);
    if request.method() == Method::OPTIONS {
        // No CORS: preflights never succeed.
        return refuse(
            StatusCode::FORBIDDEN,
            "cross-origin requests are not allowed\n",
        );
    }
    if changes_state || is_mcp {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok());
        let fetch_site = request
            .headers()
            .get("sec-fetch-site")
            .and_then(|value| value.to_str().ok());
        let allowed = match (origin, fetch_site) {
            (Some(origin), _) => state.policy.origin_allowed(origin, &host, client),
            (None, Some(site)) => matches!(site, "same-origin" | "none"),
            // Agents and scripts send neither; `/mcp` still needs a bearer token.
            (None, None) => is_mcp,
        };
        if !allowed {
            return refuse(
                StatusCode::FORBIDDEN,
                "cross-origin requests are not allowed\n",
            );
        }
    }
    request.extensions_mut().insert(client);
    let mut response = next.run(request).await;
    secure_headers(response.headers_mut());
    response
}

fn secure_headers(headers: &mut HeaderMap) {
    let set = |headers: &mut HeaderMap, name: header::HeaderName, value: &'static str| {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    };
    set(
        headers,
        header::CONTENT_SECURITY_POLICY,
        CONTENT_SECURITY_POLICY,
    );
    set(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(headers, header::REFERRER_POLICY, "no-referrer");
    set(headers, header::X_FRAME_OPTIONS, "DENY");
    set(headers, header::CACHE_CONTROL, "no-store");
    headers
        .entry("cross-origin-opener-policy")
        .or_insert(HeaderValue::from_static("same-origin"));
    headers
        .entry("cross-origin-resource-policy")
        .or_insert(HeaderValue::from_static("same-origin"));
}

/// How `/mcp` callers are identified: an agent token from the store, or no
/// token at all, as the guest of the workspace that accepts guests.
#[derive(Clone)]
pub struct McpAuth {
    pub store: Arc<Store>,
}

/// Who a `/mcp` request acts as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpCaller {
    /// No token; told apart only by what the client reports about itself.
    Guest(GuestIdentity),
    Agent(AgentIdentity),
}

async fn require_agent(State(auth): State<McpAuth>, mut request: Request, next: Next) -> Response {
    let store = auth.store.clone();
    let caller = match bearer(request.headers()) {
        // A token always wins over guest access, and a wrong one is refused
        // rather than quietly treated as a guest.
        Some(secret) => {
            let from = request
                .extensions()
                .get::<Client>()
                .map(|client| client.address.to_string());
            tokio::task::spawn_blocking(move || store.authenticate_agent(&secret, from.as_deref()))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .map(McpCaller::Agent)
        }
        None => tokio::task::spawn_blocking(move || store.guest_workspace())
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .map(McpCaller::Guest),
    };
    match caller {
        Some(caller) => {
            request.extensions_mut().insert(caller);
            next.run(request).await
        }
        None => crate::http::unauthorized_response(),
    }
}

/// One `Authorization: Bearer` header, or nothing: duplicates are refused.
fn bearer(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.to_owned())
}

/// Built-in files: small, and versioned with the binary.
fn static_file(body: &'static str, content_type: &'static str) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    // Revalidate rather than store, so an upgrade shows at once.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

async fn app_css() -> Response {
    static_file(
        include_str!("../../static/app.css"),
        "text/css; charset=utf-8",
    )
}

async fn theme_js() -> Response {
    static_file(
        include_str!("../../static/theme.js"),
        "text/javascript; charset=utf-8",
    )
}

async fn not_found() -> Response {
    refuse(StatusCode::NOT_FOUND, "not found\n")
}

/// The whole web app: `/mcp` behind agent tokens, the pages, and the guards
/// around everything.
/// `POST /webrtc/offer`: a browser device's SDP offer, answered with the
/// server's SDP (design.md §6.1a). The device's listen-only credential is
/// the bearer token; the Origin rule applies as to every POST.
async fn webrtc_offer(
    State(state): State<OfferState>,
    client: Option<axum::Extension<Client>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(secret) = bearer(&headers) else {
        return plain(
            StatusCode::UNAUTHORIZED,
            "a device credential is required\n",
        );
    };
    let store = state.store.clone();
    let device = tokio::task::spawn_blocking(move || store.authenticate_device(&secret))
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    let Some(device) = device else {
        return plain(
            StatusCode::UNAUTHORIZED,
            "the device credential isn't valid\n",
        );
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
    let peer = client.map_or(IpAddr::from([127, 0, 0, 1]), |client| client.address);
    // The SDP itself is never logged (it carries ICE credentials).
    match state.hub.offer(device.device, body, peer).await {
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

#[derive(Clone)]
struct OfferState {
    store: Arc<Store>,
    hub: Arc<webrtc::WebRtcHub>,
}

fn plain(status: StatusCode, text: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        text.to_owned(),
    )
        .into_response()
}

pub fn router(
    mcp: Router,
    auth: McpAuth,
    policy: WebPolicy,
    webrtc: Option<Arc<webrtc::WebRtcHub>>,
) -> Router {
    let pages = Router::new()
        .route("/", get(auth::home))
        .route("/login", get(auth::login_page).post(auth::login))
        .route("/logout", post(auth::logout))
        .with_state(auth::AuthState::new(auth.store.clone()));
    let offers = match webrtc {
        Some(hub) => Router::new()
            .route("/webrtc/offer", post(webrtc_offer))
            .layer(DefaultBodyLimit::max(webrtc::MAXIMUM_OFFER_BYTES))
            .with_state(OfferState {
                store: auth.store.clone(),
                hub,
            }),
        None => Router::new(),
    };
    let mcp = mcp.layer(middleware::from_fn_with_state(auth, require_agent));
    Router::new()
        .merge(offers)
        .route("/static/app.css", get(app_css))
        .route("/static/theme.js", get(theme_js))
        .merge(pages)
        .merge(mcp)
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAXIMUM_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            GuardState {
                policy: Arc::new(policy),
            },
            guard,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(trusted: &[&str], names: &[&str]) -> WebPolicy {
        WebPolicy {
            public_names: names.iter().map(|name| name.parse().unwrap()).collect(),
            trusted_proxies: trusted.iter().map(|block| block.parse().unwrap()).collect(),
            tls: false,
        }
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, value.parse().unwrap());
        }
        map
    }

    fn peer(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn forwarded_headers_are_ignored_from_an_untrusted_peer() {
        let policy = policy(&[], &[]);
        let forged = headers(&[
            ("x-forwarded-for", "10.1.1.1"),
            ("x-forwarded-proto", "https"),
        ]);
        let client = policy.client(peer("192.168.1.30:5000"), &forged);
        assert_eq!(
            client,
            Client {
                address: ip("192.168.1.30"),
                https: false
            }
        );
    }

    #[test]
    fn loopback_is_trusted_by_default_and_the_rightmost_untrusted_hop_wins() {
        let policy = policy(&[], &[]);
        // A client wrote its own leftmost entry; the proxy appended the real one.
        let proxied = headers(&[
            ("x-forwarded-for", "6.6.6.6, 203.0.113.7"),
            ("x-forwarded-proto", "https"),
        ]);
        let client = policy.client(peer("127.0.0.1:5000"), &proxied);
        assert_eq!(
            client,
            Client {
                address: ip("203.0.113.7"),
                https: true
            }
        );

        // An IPv4-mapped loopback peer from a dual-stack socket is still loopback.
        let client = policy.client(peer("[::ffff:127.0.0.1]:5000"), &proxied);
        assert_eq!(client.address, ip("203.0.113.7"));

        // No header: the proxy itself is the client.
        assert_eq!(
            policy
                .client(peer("127.0.0.1:5000"), &HeaderMap::new())
                .address,
            ip("127.0.0.1")
        );
    }

    #[test]
    fn a_trusted_proxy_block_and_a_proxy_chain() {
        let policy = policy(&["10.0.9.0/24"], &[]);
        let chain = headers(&[
            ("x-forwarded-for", "198.51.100.4, 10.0.9.12"),
            ("x-forwarded-for", "10.0.9.13"),
        ]);
        assert_eq!(
            policy.client(peer("10.0.9.14:80"), &chain).address,
            ip("198.51.100.4")
        );
        // From outside the block, the same headers count for nothing.
        assert_eq!(
            policy.client(peer("10.0.10.1:80"), &chain).address,
            ip("10.0.10.1")
        );
        // A garbled entry means the header can't be trusted at all.
        let garbled = headers(&[("x-forwarded-for", "198.51.100.4, not-an-ip")]);
        assert_eq!(
            policy.client(peer("10.0.9.14:80"), &garbled).address,
            ip("10.0.9.14")
        );
        // Entries with ports are understood.
        let ported = headers(&[("x-forwarded-for", "[2001:db8::7]:4431")]);
        assert_eq!(
            policy.client(peer("10.0.9.14:80"), &ported).address,
            ip("2001:db8::7")
        );
    }

    #[test]
    fn host_rule_accepts_ip_literals_localhost_and_public_names_only() {
        let policy = policy(&[], &["speak.example.net", "https://alt.example.net:8443"]);
        for good in [
            "127.0.0.1:8787",
            "192.168.1.20",
            "[::1]:8787",
            "localhost:8787",
            "Speak.Example.net",
            "alt.example.net:8443",
        ] {
            assert!(policy.host_allowed(good), "{good}");
        }
        for bad in [
            "evil.example",
            "speak.example.net.evil.example",
            "alt.example.net:9000",
            "",
            "a b",
        ] {
            assert!(!policy.host_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn origin_rule_accepts_the_own_origin_or_a_public_name() {
        let policy = policy(&[], &["https://speak.example.net"]);
        let plain = Client {
            address: ip("192.168.1.30"),
            https: false,
        };
        let secure = Client {
            address: ip("203.0.113.7"),
            https: true,
        };
        assert!(policy.origin_allowed("http://192.168.1.20:8787", "192.168.1.20:8787", plain));
        assert!(!policy.origin_allowed("http://192.168.1.20:9999", "192.168.1.20:8787", plain));
        assert!(!policy.origin_allowed("https://192.168.1.20:8787", "192.168.1.20:8787", plain));
        assert!(!policy.origin_allowed("http://evil.example", "192.168.1.20:8787", plain));
        assert!(!policy.origin_allowed("null", "192.168.1.20:8787", plain));
        // Behind a proxy that rewrites Host, the public name still matches.
        assert!(policy.origin_allowed("https://speak.example.net", "127.0.0.1:8787", secure));
        assert!(!policy.origin_allowed("http://speak.example.net", "127.0.0.1:8787", plain));
    }

    #[test]
    fn bearer_takes_exactly_one_header() {
        assert_eq!(
            bearer(&headers(&[("authorization", "Bearer abc")])),
            Some("abc".into())
        );
        assert_eq!(
            bearer(&headers(&[("authorization", "bearer abc")])),
            Some("abc".into())
        );
        assert_eq!(bearer(&headers(&[("authorization", "Basic abc")])), None);
        assert_eq!(
            bearer(&headers(&[
                ("authorization", "Bearer a"),
                ("authorization", "Bearer b")
            ])),
            None
        );
        assert_eq!(bearer(&HeaderMap::new()), None);
    }
}
