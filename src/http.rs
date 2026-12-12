//! Authenticated Streamable HTTP transport for MCP, on one or more addresses.

use std::{
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::transport::{
    StreamableHttpServerConfig, StreamableHttpService,
    streamable_http_server::session::local::LocalSessionManager,
};
use serde::{Deserialize, Serialize};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{
    mcp::AgentSpeakServer,
    private_file::{constant_time_equal, random_token, write_private_json},
};

const DESCRIPTOR_SCHEMA_VERSION: u32 = 1;
const MCP_PATH: &str = "/mcp";
const MAXIMUM_REQUEST_BYTES: usize = 128 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpMcpDescriptor {
    pub schema_version: u32,
    pub transport: String,
    pub url: String,
    pub authorization: HttpAuthorizationDescriptor,
}

impl std::fmt::Debug for HttpMcpDescriptor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpMcpDescriptor")
            .field("schema_version", &self.schema_version)
            .field("transport", &self.transport)
            .field("url", &self.url)
            .field("authorization", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpAuthorizationDescriptor {
    pub scheme: String,
    pub token: String,
}

#[derive(Clone)]
struct BearerToken(Arc<str>);

/// What web mode adds: the store for agent tokens, and the request guards.
pub struct WebSetup {
    pub store: Arc<crate::store::Store>,
    pub settings: Arc<crate::web::settings::SettingsFile>,
    pub policy: crate::web::WebPolicy,
    pub webrtc: crate::web::webrtc::WebRtcOptions,
    /// Shown in Settings › Server; set when the server starts.
    pub data_dir: std::path::PathBuf,
    /// Uploaded sounds (design.md §9).
    pub audio_dir: std::path::PathBuf,
}

/// Running authenticated MCP listeners that share one bearer token.
pub struct HttpMcpServer {
    descriptor_path: Option<PathBuf>,
    cancellation: CancellationToken,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl HttpMcpServer {
    /// Bind every address first, so a taken port fails before anything is
    /// published, then write the descriptor (if any) for the first one.
    ///
    /// Without `web`, this is the desktop transport: `/mcp` only, guarded by
    /// the descriptor's token, which is then required. With `web`, it's the
    /// whole web app (`crate::web`): agents use their own tokens or guest
    /// access, and no descriptor is written.
    pub async fn start(
        addresses: &[SocketAddr],
        descriptor_path: Option<&Path>,
        server: AgentSpeakServer,
        web: Option<WebSetup>,
    ) -> io::Result<Self> {
        let descriptor_path = descriptor_path.map(Path::to_owned);
        match &descriptor_path {
            Some(path) => validate_descriptor_path(path)?,
            None if web.is_none() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the desktop HTTP transport needs a descriptor file",
                ));
            }
            None => {}
        }
        if descriptor_path.is_some() && web.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "web mode publishes no descriptor; agents use tokens or guest access",
            ));
        }
        if addresses.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no HTTP address given",
            ));
        }

        // An ephemeral web port (0) makes the audio ports ephemeral too.
        let ephemeral = addresses[0].port() == 0;
        let mut listeners = Vec::with_capacity(addresses.len());
        for address in addresses {
            let listener = TcpListener::bind(address).await.map_err(|error| {
                io::Error::new(error.kind(), format!("can't listen on {address}: {error}"))
            })?;
            listeners.push(listener);
        }
        let bound: Vec<SocketAddr> = listeners
            .iter()
            .map(TcpListener::local_addr)
            .collect::<io::Result<_>>()?;
        let streams = server.device_streams().clone();
        let directory = server.devices().clone();
        let app_server = server.clone();
        let token = random_token()?;
        let descriptor = HttpMcpDescriptor {
            schema_version: DESCRIPTOR_SCHEMA_VERSION,
            transport: "streamable_http".to_owned(),
            url: format!("http://{}{MCP_PATH}", connectable(bound[0])),
            authorization: HttpAuthorizationDescriptor {
                scheme: "Bearer".to_owned(),
                token: token.clone(),
            },
        };

        let cancellation = CancellationToken::new();
        let config = StreamableHttpServerConfig::default();
        // In web mode the web guards apply one Host rule to every route.
        let config = match (web.is_some(), allowed_hosts(&bound)) {
            (false, Some(hosts)) => config.with_allowed_hosts(hosts),
            _ => config.disable_allowed_hosts(),
        };
        let config = config
            .with_json_response(true)
            .with_max_request_body_bytes(MAXIMUM_REQUEST_BYTES)
            .with_cancellation_token(cancellation.child_token());
        let service: StreamableHttpService<AgentSpeakServer, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(server.clone()),
                Arc::new(LocalSessionManager::default()),
                config,
            );
        let mcp = Router::new().nest_service(MCP_PATH, service);
        let (router, path) = match web {
            None => (
                mcp.layer(middleware::from_fn_with_state(
                    BearerToken(Arc::from(token)),
                    require_bearer,
                )),
                MCP_PATH,
            ),
            Some(setup) => {
                let web_port = if ephemeral { 0 } else { bound[0].port() };
                let webrtc = setup
                    .webrtc
                    .config(SocketAddr::new(bound[0].ip(), web_port));
                let hub = crate::web::webrtc::WebRtcHub::start(webrtc.clone(), streams.clone())
                    .map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "can't listen on udp {} or tcp {}: {error}",
                                webrtc.bind, webrtc.tcp_bind
                            ),
                        )
                    })?;
                eprintln!("listening on udp {} (WebRTC audio)", hub.local_addr());
                eprintln!(
                    "listening on tcp {} (WebRTC audio over TCP)",
                    hub.tcp_local_addr()
                );
                for address in &webrtc.addresses {
                    eprintln!("offering WebRTC address {address}");
                }
                let listen = crate::web::listen::ListenSetup {
                    hub: Arc::new(hub),
                    streams,
                    directory,
                    activity: app_server.activity().clone(),
                    shutdown: cancellation.child_token(),
                };
                // Changes another process (the CLI) commits take effect
                // here without a restart (design.md §9, MT-26).
                tokio::spawn(crate::web::settings::follow_store(
                    setup.store.clone(),
                    setup.settings.clone(),
                    app_server.clone(),
                    cancellation.child_token(),
                ));
                let app = crate::web::pages::AppSetup {
                    shutdown: cancellation.child_token(),
                    server: app_server,
                    streams: listen.streams.clone(),
                    network: crate::web::pages::NetworkFacts {
                        http: bound.clone(),
                        udp: Some(listen.hub.local_addr()),
                        tcp: Some(listen.hub.tcp_local_addr()),
                        trusted_proxies: setup.policy.trusted_proxies.clone(),
                    },
                    settings: setup.settings.clone(),
                    data_dir: setup.data_dir.clone(),
                    audio_dir: setup.audio_dir.clone(),
                };
                let auth = crate::web::McpAuth { store: setup.store };
                (
                    crate::web::router(mcp, auth, setup.policy, Some(listen), Some(app)),
                    "/",
                )
            }
        };

        if let Some(path) = &descriptor_path {
            write_private_json(path, &descriptor)?;
        }
        for address in &bound {
            // Facts only: the protocol of each address, no judgement (design.md §13.1).
            eprintln!("listening on http://{address}{path} (HTTP)");
        }
        let mut servers = tokio::task::JoinSet::new();
        for listener in listeners {
            let router = router.clone();
            let graceful_cancellation = cancellation.clone();
            servers.spawn(async move {
                axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(async move {
                    graceful_cancellation.cancelled_owned().await;
                })
                .await
                .map_err(io::Error::other)
            });
        }
        // The first listener to fail stops the rest; a clean shutdown ends them all.
        let failure_cancellation = cancellation.clone();
        let task = tokio::spawn(async move {
            let mut outcome = Ok(());
            while let Some(result) = servers.join_next().await {
                let result = join_result(result);
                if result.is_err() && outcome.is_ok() {
                    failure_cancellation.cancel();
                    outcome = result;
                }
            }
            outcome
        });

        Ok(Self {
            descriptor_path,
            cancellation,
            task: Some(task),
        })
    }

    /// Run until the listener fails or the caller requests an orderly shutdown.
    pub async fn run_until<F>(mut self, shutdown: F) -> io::Result<()>
    where
        F: Future<Output = io::Result<()>>,
    {
        let mut task = self.task.take().expect("HTTP server task is present");
        tokio::pin!(shutdown);
        let result = tokio::select! {
            result = &mut task => join_result(result),
            signal = &mut shutdown => {
                self.cancellation.cancel();
                let task_result = join_result(task.await);
                signal.and(task_result)
            }
        };
        self.cancellation.cancel();
        let cleanup = self
            .descriptor_path
            .as_deref()
            .map_or(Ok(()), remove_descriptor);
        result.and(cleanup)
    }

    pub async fn shutdown(self) -> io::Result<()> {
        self.run_until(async { Ok(()) }).await
    }
}

impl Drop for HttpMcpServer {
    fn drop(&mut self) {
        self.cancellation.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(path) = &self.descriptor_path {
            let _ = remove_descriptor(path);
        }
    }
}

/// `Host` values to accept. The SDK's loopback names, plus each specific
/// address we listen on, so `--http 192.168.1.20:8787` can be reached by that
/// address. A wildcard bind can be reached through any interface address, so
/// the check is off (`None`); the bearer token, which a DNS-rebinding page can't
/// know, is still required on every request.
fn allowed_hosts(bound: &[SocketAddr]) -> Option<Vec<String>> {
    let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(String::from).to_vec();
    for address in bound {
        let ip = address.ip();
        if ip.is_unspecified() {
            return None;
        }
        let host = match ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        };
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    Some(hosts)
}

/// A wildcard bind address can't be dialled everywhere; local clients reach it
/// through loopback on the same port.
fn connectable(address: SocketAddr) -> SocketAddr {
    match address.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), address.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(Ipv6Addr::LOCALHOST.into(), address.port())
        }
        _ => address,
    }
}

fn validate_descriptor_path(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "HTTP descriptor path must be absolute",
        ));
    }
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "HTTP descriptor path has no parent directory",
        )
    })?;
    if !parent.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "HTTP descriptor parent directory does not exist",
        ));
    }
    Ok(())
}

async fn require_bearer(
    State(expected): State<BearerToken>,
    request: Request,
    next: Next,
) -> Response {
    if authorized(request.headers(), &expected.0) {
        next.run(request).await
    } else {
        unauthorized_response()
    }
}

fn authorized(headers: &axum::http::HeaderMap, expected: &str) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let Ok(value) = value.to_str() else {
        return false;
    };
    let Some((scheme, token)) = value.split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer") && constant_time_equal(token, expected)
}

pub(crate) fn unauthorized_response() -> Response {
    unauthorized_response_saying("Unauthorized")
}

pub(crate) fn unauthorized_response_saying(message: &'static str) -> Response {
    let mut response = (StatusCode::UNAUTHORIZED, message).into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        axum::http::HeaderValue::from_static("Bearer"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn join_result(result: Result<io::Result<()>, tokio::task::JoinError>) -> io::Result<()> {
    result.map_err(io::Error::other)?
}

fn remove_descriptor(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{ConfigOrigin, parse_config},
        mcp::AgentSpeakServer,
    };
    use rmcp::{
        ServiceExt,
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    use std::time::Duration;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    const INERT_PROFILE: &str = include_str!("../tests/fixtures/inert-profile.toml");

    fn inert_server() -> AgentSpeakServer {
        let config =
            parse_config(INERT_PROFILE, Path::new("."), ConfigOrigin::BuiltInDefaults).unwrap();
        AgentSpeakServer::new(config).unwrap()
    }

    #[test]
    fn bearer_auth_accepts_one_exact_credential_and_rejects_ambiguous_headers() {
        let mut headers = axum::http::HeaderMap::new();
        assert!(!authorized(&headers, "secret"));

        headers.insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
        assert!(!authorized(&headers, "secret"));

        headers.insert(header::AUTHORIZATION, "bearer secret".parse().unwrap());
        assert!(authorized(&headers, "secret"));

        headers.append(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(!authorized(&headers, "secret"));
    }

    #[tokio::test]
    async fn streamable_http_requires_bearer_and_serves_the_policy_shaped_tools() {
        let directory = tempfile::tempdir().unwrap();
        let descriptor_path = directory.path().join("http.json");
        let agent = inert_server();
        let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let http = HttpMcpServer::start(&[loopback], Some(&descriptor_path), agent.clone(), None)
            .await
            .unwrap();
        let descriptor: HttpMcpDescriptor =
            serde_json::from_slice(&std::fs::read(&descriptor_path).unwrap()).unwrap();

        assert_eq!(descriptor.schema_version, DESCRIPTOR_SCHEMA_VERSION);
        assert_eq!(descriptor.transport, "streamable_http");
        assert!(descriptor.url.starts_with("http://127.0.0.1:"));
        assert!(descriptor.url.ends_with(MCP_PATH));
        assert_eq!(descriptor.authorization.scheme, "Bearer");
        assert_eq!(descriptor.authorization.token.len(), 64);
        assert!(!format!("{descriptor:?}").contains(&descriptor.authorization.token));
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&descriptor_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let unauthorized = StreamableHttpClientTransport::from_uri(descriptor.url.clone());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), ().serve(unauthorized))
                .await
                .unwrap()
                .is_err()
        );

        let authorized = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(descriptor.url.clone())
                .auth_header(descriptor.authorization.token.clone()),
        );
        let client = ().serve(authorized).await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(
            tools
                .into_iter()
                .map(|tool| tool.name.into_owned())
                .collect::<Vec<_>>(),
            [
                "cancel_playback",
                "get_audio_capabilities",
                "get_playback_status"
            ]
        );
        client.cancel().await.unwrap();

        http.shutdown().await.unwrap();
        assert!(!descriptor_path.exists());
        agent.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn listens_on_every_address_and_shares_one_token() {
        let directory = tempfile::tempdir().unwrap();
        let descriptor_path = directory.path().join("http.json");
        let agent = inert_server();
        let addresses: Vec<SocketAddr> = vec![
            "127.0.0.1:0".parse().unwrap(),
            "127.0.0.1:0".parse().unwrap(),
        ];
        let http = HttpMcpServer::start(&addresses, Some(&descriptor_path), agent.clone(), None)
            .await
            .unwrap();
        let descriptor: HttpMcpDescriptor =
            serde_json::from_slice(&std::fs::read(&descriptor_path).unwrap()).unwrap();
        assert!(descriptor.url.starts_with("http://127.0.0.1:"));
        http.shutdown().await.unwrap();
        assert!(!descriptor_path.exists());
        agent.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_taken_port_fails_before_the_descriptor_is_written() {
        let directory = tempfile::tempdir().unwrap();
        let descriptor_path = directory.path().join("http.json");
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let agent = inert_server();
        let error = HttpMcpServer::start(
            &[taken.local_addr().unwrap()],
            Some(&descriptor_path),
            agent.clone(),
            None,
        )
        .await
        .err()
        .expect("binding a taken port must fail");
        assert!(error.to_string().contains("can't listen on"));
        assert!(!descriptor_path.exists());
        agent.shutdown().await.unwrap();
    }

    #[test]
    fn host_check_covers_each_specific_address_and_is_off_for_wildcards() {
        let address = |text: &str| text.parse::<SocketAddr>().unwrap();
        assert_eq!(
            allowed_hosts(&[address("127.0.0.1:0")]).unwrap(),
            ["localhost", "127.0.0.1", "::1"]
        );
        assert_eq!(
            allowed_hosts(&[
                address("127.0.0.1:0"),
                address("192.168.1.20:8787"),
                address("[fd7a::5]:8787")
            ])
            .unwrap(),
            ["localhost", "127.0.0.1", "::1", "192.168.1.20", "[fd7a::5]"]
        );
        assert_eq!(
            allowed_hosts(&[address("127.0.0.1:0"), address("0.0.0.0:8787")]),
            None
        );
        assert_eq!(allowed_hosts(&[address("[::]:8787")]), None);
    }

    #[test]
    fn wildcard_binds_are_published_as_loopback() {
        assert_eq!(
            connectable("0.0.0.0:8787".parse().unwrap()).to_string(),
            "127.0.0.1:8787"
        );
        assert_eq!(
            connectable("[::]:8787".parse().unwrap()).to_string(),
            "[::1]:8787"
        );
        assert_eq!(
            connectable("192.168.1.20:8787".parse().unwrap()).to_string(),
            "192.168.1.20:8787"
        );
    }

    #[test]
    fn descriptor_path_must_be_absolute() {
        assert!(validate_descriptor_path(Path::new("http.json")).is_err());
    }
}
