//! The web server's request guards and router.
//!
//! Every request passes, in order:
//! 1. **client resolution:** the peer address, or the forwarded client when the
//!    peer is a trusted proxy (loopback, or `--trusted-proxy`);
//! 2. **a well-formed `Host`**, any name: a server listening
//!    beyond loopback with no password set is a deliberate choice, so names
//!    aren't restricted. DNS rebinding is not blocked by name;
//!    `--public-name` only widens the `Origin` rule (step 3);
//! 3. **the `Origin` rule** for state-changing requests and `/mcp`;
//! 4. **security headers** on every response, and no CORS.

pub mod auth;
pub mod i18n;
pub mod listen;
pub mod pages;
pub mod scope;
pub mod settings;
pub mod sounds;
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
    store::{Principal, Store},
};

/// Request bodies for `/mcp` and `/api`.
pub const MAXIMUM_BODY_BYTES: usize = 128 * 1024;

/// The policy is strict enough that pages can't run inline script or load
/// anything from elsewhere. `blob:` media is the page-generated keep-alive.
/// Web Awesome's components set style attributes (Lit's styleMap) and read
/// their built-in icons from `data:` URLs: style attributes are allowed,
/// `<style>` elements and stylesheets still only from here, and a style
/// can reach nothing outside (img-src, font-src).
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
    style-src 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data:; \
    font-src 'self'; connect-src 'self' data:; \
    media-src 'self' blob:; manifest-src 'self'; base-uri 'none'; form-action 'self'; \
    frame-ancestors 'none'";

/// Settings the guards need, fixed at startup.
#[derive(Clone, Debug, Default)]
pub struct WebPolicy {
    pub public_names: Vec<PublicName>,
    pub trusted_proxies: Vec<IpNet>,
    /// Whether this server terminates TLS itself.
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

    /// Any well-formed `Host` is accepted; there is no list of names.
    pub fn host_well_formed(host: &str) -> bool {
        split_authority(host).is_some()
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
/// What an agent without a key is told, on `/mcp` and on the OAuth
/// addresses MCP clients try next.
pub const NEEDS_AGENT_KEY: &str = "Agent Speak needs an agent key, not a sign-in. \
    Add this agent on the web UI's Agents page and use the command shown there; \
    it sends the key.\n";

/// Where MCP clients look for OAuth sign-in (MCP authorization spec, RFC
/// 8414, RFC 9728, and the defaults clients fall back to).
fn is_oauth_path(path: &str) -> bool {
    matches!(path, "/register" | "/authorize" | "/token")
        || path.starts_with("/.well-known/oauth-")
        || path.starts_with("/.well-known/openid-configuration")
}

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
    if !WebPolicy::host_well_formed(&host) {
        tracing::info!(%host, path = request.uri().path(), "refused: malformed Host");
        return refuse(StatusCode::BAD_REQUEST, "malformed Host header\n");
    }
    // MCP clients without a key try OAuth sign-in next; say plainly that
    // agents use keys instead. Answered before the origin check: these
    // requests change nothing.
    if is_oauth_path(request.uri().path()) {
        tracing::info!(
            path = request.uri().path(),
            "refused: an agent tried OAuth sign-in"
        );
        return refuse(StatusCode::NOT_FOUND, NEEDS_AGENT_KEY);
    }
    let is_mcp = request.uri().path() == "/mcp" || request.uri().path().starts_with("/mcp/");
    let changes_state = !matches!(*request.method(), Method::GET | Method::HEAD);
    if request.method() == Method::OPTIONS {
        tracing::info!(path = request.uri().path(), "refused: CORS preflight");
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
            // An opaque origin says nothing; judge by where the browser
            // says the request came from.
            (Some("null"), Some(site)) => matches!(site, "same-origin" | "none"),
            (Some(origin), _) => state.policy.origin_allowed(origin, &host, client),
            (None, Some(site)) => matches!(site, "same-origin" | "none"),
            // Agents and scripts send neither; `/mcp` still needs a bearer token.
            (None, None) => is_mcp,
        };
        if !allowed {
            tracing::info!(
                method = %request.method(),
                path = request.uri().path(),
                origin = origin.unwrap_or("-"),
                fetch_site = fetch_site.unwrap_or("-"),
                %host,
                "refused: origin not allowed"
            );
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
    // `no-referrer` would make Safari send `Origin: null` on same-origin
    // form posts. Setup codes travel in the fragment, never a referrer.
    set(headers, header::REFERRER_POLICY, "same-origin");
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
/// token at all, as a guest of the workspaces that accept guests.
#[derive(Clone)]
pub struct McpAuth {
    pub store: Arc<Store>,
}

/// Who a `/mcp` request comes from, and the workspace its address names.
/// Each tool call resolves its workspace from these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpCaller {
    /// An agent token, or none: a guest, told apart only by what the
    /// client reports about itself.
    pub principal: Principal,
    /// `/mcp/w/<id>`: this workspace and no other.
    pub pinned: Option<Arc<str>>,
}

/// The workspace a `/mcp` path names: `/mcp` none, `/mcp/w/<id>` that one.
/// Anything else isn't an MCP address.
fn mcp_workspace(path: &str) -> Option<Option<String>> {
    let rest = path.strip_prefix("/mcp")?;
    if rest.is_empty() || rest == "/" {
        return Some(None);
    }
    let slug = rest.strip_prefix("/w/")?.trim_end_matches('/');
    crate::store::valid_slug(slug).then(|| Some(slug.to_owned()))
}

async fn require_agent(State(auth): State<McpAuth>, mut request: Request, next: Next) -> Response {
    let Some(pinned) = mcp_workspace(request.uri().path()) else {
        return refuse(StatusCode::NOT_FOUND, "not found\n");
    };
    let store = auth.store.clone();
    let principal = match bearer(request.headers()) {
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
                .map(Principal::Agent)
        }
        // A guest goes on only if a workspace it could use takes guests.
        None => {
            let wanted = pinned.clone();
            tokio::task::spawn_blocking(move || store.admit_guest(wanted.as_deref()))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(false)
                .then_some(Principal::Guest)
        }
    };
    match principal {
        Some(principal) => {
            request.extensions_mut().insert(McpCaller {
                principal,
                pinned: pinned.map(Arc::from),
            });
            next.run(request).await
        }
        None => crate::http::unauthorized_response_saying(NEEDS_AGENT_KEY),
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

async fn icon_svg() -> Response {
    static_file(include_str!("../../static/icon.svg"), "image/svg+xml")
}

/// iOS home-screen icon: square, as iOS rounds the corners itself.
async fn apple_touch_icon() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_bytes!("../../static/apple-touch-icon.png").as_slice(),
    )
        .into_response()
}

async fn theme_js() -> Response {
    static_file(
        include_str!("../../static/theme.js"),
        "text/javascript; charset=utf-8",
    )
}

/// This build's fingerprint of the files under static/ (see build.rs).
pub const ASSETS_VERSION: &str = env!("ASSETS_VERSION");

/// The address a page loads a static file from: under this build's
/// fingerprint, so an upgrade is never served from an old cache.
pub fn asset(path: &str) -> String {
    format!("/assets/{ASSETS_VERSION}/{path}")
}

/// `/assets/<version>/<path>`: the file at `/static/<path>`. This build's
/// version may be kept for a year, since a change makes a new address;
/// another version (a page from before an upgrade) gets today's file,
/// not to be kept. Rewritten before routing, so the file's own route
/// matches it as usual.
async fn versioned(mut request: Request, next: Next) -> Response {
    let Some(after) = request.uri().path().strip_prefix("/assets/") else {
        return next.run(request).await;
    };
    let Some((version, rest)) = after.split_once('/') else {
        return not_found().await;
    };
    let current = version == ASSETS_VERSION;
    let Ok(uri) = format!("/static/{rest}").parse() else {
        return not_found().await;
    };
    *request.uri_mut() = uri;
    let mut response = next.run(request).await;
    if response.status().is_success() {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if current {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            }),
        );
    }
    response
}

async fn not_found() -> Response {
    refuse(StatusCode::NOT_FOUND, "not found\n")
}

/// The whole web app: `/mcp` behind agent tokens, the pages, and the guards
/// around everything.
pub fn router(
    mcp: Router,
    auth: McpAuth,
    policy: WebPolicy,
    listen: Option<listen::ListenSetup>,
    app: Option<pages::AppSetup>,
) -> Router {
    let sign_in = auth::AuthState::new(auth.store.clone());
    let pages = Router::new()
        .route("/login", get(auth::login_page).post(auth::login))
        .route("/logout", post(auth::logout))
        .with_state(sign_in.clone());
    let (app, in_app) = match app {
        Some(setup) => {
            let (app, in_app) = pages::routes(sign_in.clone(), setup);
            (app, Some(in_app))
        }
        None => (Router::new(), None),
    };
    let devices = match listen {
        Some(setup) => listen::routes(sign_in, setup, in_app),
        None => Router::new(),
    };
    let mcp = mcp.layer(middleware::from_fn_with_state(auth, require_agent));
    let app = Router::new()
        .merge(devices)
        .merge(app)
        .route("/static/app.css", get(app_css))
        .route("/static/theme.js", get(theme_js))
        // The app's icon, the same as the VS Code extension's; public, like
        // the stylesheet, so the sign-in page has it too.
        .route("/static/icon.svg", get(icon_svg))
        .route("/favicon.ico", get(icon_svg))
        .route("/apple-touch-icon.png", get(apple_touch_icon))
        .merge(pages)
        .merge(mcp)
        .fallback(not_found);
    Router::new()
        .fallback_service(app)
        .layer(middleware::from_fn(i18n::scope))
        .layer(middleware::from_fn(versioned))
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
    fn any_well_formed_host_is_accepted() {
        for good in [
            "127.0.0.1:8787",
            "[::1]:8787",
            "localhost:8787",
            "WS-Workstation:8787",
            "ws-workstation.local",
            "speak.example.net",
        ] {
            assert!(WebPolicy::host_well_formed(good), "{good}");
        }
        for bad in ["", "a b"] {
            assert!(!WebPolicy::host_well_formed(bad), "{bad}");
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
