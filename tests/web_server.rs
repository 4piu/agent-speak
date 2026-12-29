//! `serve --web`: request guards and agent tokens, checked over real sockets.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

mod common;
use common::WAIT;

const INERT_PROFILE: &str = include_str!("fixtures/inert-profile.toml");
const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#;

fn agent_speak(args: &[&str], data: &std::path::Path, stdin: Option<&str>) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-speak"))
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

struct Server {
    child: Child,
    port: u16,
    log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Server {
    /// No secret appears in the server log. Each secret
    /// is checked by its value, without a cookie's `name=` part.
    fn assert_log_free_of(&self, secrets: &[&str]) {
        let log = self.log.lock().unwrap().join("\n");
        assert!(
            log.lines().count() > 10,
            "the server logged too little to tell:\n{log}"
        );
        for secret in secrets {
            let value = secret.split_once('=').map_or(*secret, |(_, value)| value);
            assert!(value.len() >= 8, "not a secret: {value}");
            assert!(
                !log.contains(value),
                "the server log holds a secret:\n{log}"
            );
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(data: &std::path::Path, config: &std::path::Path) -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-speak"))
        .args(["serve", "--web", "--http", "127.0.0.1:0", "--config"])
        .arg(config)
        .arg("--data-dir")
        .arg(data)
        // Stand-in hardware (debug builds): the OS default and one more.
        .env(
            "AGENT_SPEAK_TEST_OUTPUTS",
            "builtin|Built-in Audio|default;hdmi|HDMI Output",
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("listening on http://127.0.0.1:") {
                let port: u16 = rest.split('/').next().unwrap().parse().unwrap();
                let _ = sender.send(Ok(port));
            }
            seen.lock().unwrap().push(line);
        }
        let _ = sender.send(Err(seen.lock().unwrap().join("\n")));
    });
    let port = match receiver.recv_timeout(WAIT) {
        Ok(Ok(port)) => port,
        Ok(Err(output)) => panic!("server exited before listening:\n{output}"),
        Err(error) => panic!("server did not report its address: {error}"),
    };
    Server { child, port, log }
}

/// One HTTP/1.1 request; returns the status code and the raw head.
fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let (status, head, _) = exchange(port, method, path, headers, body);
    (status, head)
}

/// One HTTP/1.1 request; returns the status, the lowercased head and the body.
fn exchange(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"))
    {
        head.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    // A refused oversized body may close the connection mid-upload.
    let _ = stream.write_all(body.as_bytes());
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let (head, rest) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    (status, head.to_ascii_lowercase(), rest.to_owned())
}

fn cookie_from(head: &str) -> Option<String> {
    head.lines()
        .find_map(|line| line.strip_prefix("set-cookie: "))
        .and_then(|cookie| cookie.split(';').next())
        .map(str::to_owned)
}

fn mcp_headers<'a>(token: &'a str, extra: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("Authorization", token),
    ];
    headers.extend_from_slice(extra);
    headers
}

#[test]
fn web_mode_guards_every_request_and_serves_mcp_to_agent_tokens() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    // Debug logging, so the log check at the end has something to look at.
    std::fs::write(
        &config,
        INERT_PROFILE.replace(r#"level = "error""#, r#"level = "debug""#),
    )
    .unwrap();
    assert!(
        agent_speak(
            &["user", "password", "--stdin"],
            &data,
            Some("a long enough passphrase\n")
        )
        .status
        .success()
    );
    let created = agent_speak(&["token", "create", "remote-agent"], &data, None);
    let token = String::from_utf8(created.stdout).unwrap().trim().to_owned();
    let bearer = format!("Bearer {token}");

    let server = start(&data, &config);
    let port = server.port;

    // The sign-in page, with the security headers.
    let (status, head) = request(port, "GET", "/login", &[], "");
    assert_eq!(status, 200);
    assert!(
        head.contains("content-security-policy: default-src 'none'"),
        "{head}"
    );
    assert!(head.contains("x-content-type-options: nosniff"));
    assert!(head.contains("frame-ancestors 'none'"));
    assert!(!head.contains("access-control-allow-origin"));

    // Any host name reaches the server (no Host allow-list).
    assert_eq!(
        request(
            port,
            "GET",
            "/login",
            &[("Host", "ws-workstation.local:8787")],
            ""
        )
        .0,
        200
    );
    assert_eq!(
        request(port, "GET", "/login", &[("Host", "localhost:1")], "").0,
        200
    );

    // No CORS, and state changes need a matching Origin.
    assert_eq!(
        request(
            port,
            "OPTIONS",
            "/mcp",
            &[("Origin", "http://evil.example")],
            ""
        )
        .0,
        403
    );
    assert_eq!(request(port, "POST", "/", &[], "x").0, 403);
    assert_eq!(
        request(port, "POST", "/", &[("Sec-Fetch-Site", "cross-site")], "x").0,
        403
    );

    // `/mcp` with the agent token, without it, and from a foreign page.
    assert_eq!(
        request(port, "POST", "/mcp", &mcp_headers(&bearer, &[]), INITIALIZE).0,
        200
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/mcp",
            &mcp_headers("Bearer ask_agent_nope", &[]),
            INITIALIZE
        )
        .0,
        401
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/mcp",
            &mcp_headers(&bearer, &[("Origin", "http://evil.example")]),
            INITIALIZE
        )
        .0,
        403
    );
    let own_origin = format!("http://127.0.0.1:{port}");
    assert_eq!(
        request(
            port,
            "POST",
            "/mcp",
            &mcp_headers(&bearer, &[("Origin", &own_origin)]),
            INITIALIZE
        )
        .0,
        200
    );

    // Bodies are bounded.
    let oversized = "x".repeat(200 * 1024);
    assert_eq!(
        request(port, "POST", "/mcp", &mcp_headers(&bearer, &[]), &oversized).0,
        413
    );

    // Loopback is a trusted proxy: the rightmost untrusted hop is recorded,
    // not the client-written leftmost one.
    assert_eq!(
        request(
            port,
            "POST",
            "/mcp",
            &mcp_headers(&bearer, &[("X-Forwarded-For", "6.6.6.6, 203.0.113.9")]),
            INITIALIZE
        )
        .0,
        200
    );
    let listed = String::from_utf8(agent_speak(&["token", "list"], &data, None).stdout).unwrap();
    assert!(listed.contains("203.0.113.9"), "{listed}");
    assert!(!listed.contains("6.6.6.6"));

    // Revoking from the CLI while the server runs takes effect at once.
    assert!(
        agent_speak(&["token", "revoke", "remote-agent"], &data, None)
            .status
            .success()
    );
    assert_eq!(
        request(port, "POST", "/mcp", &mcp_headers(&bearer, &[]), INITIALIZE).0,
        401
    );
    server.assert_log_free_of(&[&token]);
}

#[test]
fn signing_in_and_out_of_the_web_ui() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    assert!(
        agent_speak(
            &["user", "password", "--stdin"],
            &data,
            Some("a long enough passphrase\n")
        )
        .status
        .success()
    );
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let form = [
        ("Origin", origin.as_str()),
        ("Content-Type", "application/x-www-form-urlencoded"),
    ];

    let (status, head) = request(port, "GET", "/", &[], "");
    assert_eq!(status, 303);
    // The address on its own is the listen page, which has its own
    // sign-in; the full app sends a stranger to sign in.
    assert!(head.contains("location: /listen"), "{head}");
    let (status, head) = request(port, "GET", "/activity", &[], "");
    assert_eq!(status, 303);
    assert!(head.contains("location: /login"));
    let (status, head) = request(port, "GET", "/static/app.css", &[], "");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/css"));
    // The app's icon (the VS Code extension's) shows on the sign-in page
    // too, and on an iPhone's home screen.
    for (path, kind) in [
        ("/static/icon.svg", "image/svg+xml"),
        ("/favicon.ico", "image/svg+xml"),
        ("/apple-touch-icon.png", "image/png"),
    ] {
        let (status, head) = request(port, "GET", path, &[], "");
        assert_eq!(status, 200, "{path}");
        assert!(
            head.contains(&format!("content-type: {kind}")),
            "{path}: {head}"
        );
    }

    // Wrong password, and a sign-in posted from another site.
    assert_eq!(
        request(
            port,
            "POST",
            "/login",
            &form,
            "name=admin&password=wrong-password-1"
        )
        .0,
        401
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/login",
            &[
                ("Origin", "http://evil.example"),
                ("Content-Type", "application/x-www-form-urlencoded")
            ],
            "name=admin&password=a+long+enough+passphrase"
        )
        .0,
        403
    );

    // One user: the form asks only for the password.
    let login = exchange(port, "GET", "/login", &[], "").2;
    assert!(!login.contains("Username"), "{login}");
    let (status, head) = request(
        port,
        "POST",
        "/login",
        &form,
        "password=a+long+enough+passphrase",
    );
    assert_eq!(status, 303, "{head}");
    assert!(
        head.contains("httponly") && head.contains("samesite=strict"),
        "{head}"
    );
    let cookie = cookie_from(&head).expect("a session cookie");
    assert!(cookie.starts_with("ask_session=ask_session_"));

    let (status, _) = request(port, "GET", "/activity", &[("Cookie", &cookie)], "");
    assert_eq!(status, 200);
    assert_eq!(
        request(port, "GET", "/login", &[("Cookie", &cookie)], "").0,
        303,
        "already signed in"
    );

    let mut out = form.to_vec();
    out.push(("Cookie", &cookie));
    let (status, head) = request(port, "POST", "/logout", &out, "");
    assert_eq!(status, 303);
    assert!(head.contains("max-age=0"));
    assert_eq!(
        request(port, "GET", "/activity", &[("Cookie", &cookie)], "").0,
        303,
        "the old cookie is dead"
    );

    // Repeated failures slow further attempts down, even with the right password.
    for _ in 0..4 {
        request(
            port,
            "POST",
            "/login",
            &form,
            "name=admin&password=wrong-password-1",
        );
    }
    let (status, head) = request(
        port,
        "POST",
        "/login",
        &form,
        "name=admin&password=a+long+enough+passphrase",
    );
    assert_eq!(status, 429);
    assert!(head.contains("retry-after:"));
}

/// Settings › Account: the browsers signed in, signing
/// another one out, and changing the password with the current one, after
/// which only the browser that changed it stays signed in.
#[test]
fn settings_account_lists_sign_ins_and_changes_the_password() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    assert!(
        agent_speak(
            &["user", "password", "--stdin"],
            &data,
            Some("a long enough passphrase\n")
        )
        .status
        .success()
    );
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let sign_in = |agent: &str, password: &str| {
        let (status, head) = request(
            port,
            "POST",
            "/login",
            &[
                ("Origin", origin.as_str()),
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("User-Agent", agent),
            ],
            &format!("name=admin&password={}", password.replace(' ', "+")),
        );
        assert_eq!(status, 303, "{head}");
        cookie_from(&head).unwrap()
    };
    let firefox = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
    let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
    let here = sign_in(firefox, "a long enough passphrase");
    let phone = sign_in(iphone, "a long enough passphrase");
    let post = |path: &str, cookie: &str, body: &str| {
        exchange(
            port,
            "POST",
            path,
            &[
                ("Origin", origin.as_str()),
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Cookie", cookie),
                ("User-Agent", firefox),
            ],
            body,
        )
    };
    let signed_in =
        |cookie: &str| request(port, "GET", "/activity", &[("Cookie", cookie)], "").0 == 200;

    let page = exchange(
        port,
        "GET",
        "/settings?open=account",
        &[("Cookie", &here)],
        "",
    )
    .2;
    assert!(
        page.contains("Password set · 2 browsers signed in"),
        "{page}"
    );
    assert!(
        page.contains("Firefox on Linux <span class=\"badge-pill blue\">This browser</span>"),
        "{page}"
    );
    // Another browser signs out from here; this one has no button.
    let other = page
        .split("/settings/account/sign-ins/")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap()
        .to_owned();
    assert_eq!(page.matches("/settings/account/sign-ins/").count(), 1);
    assert_eq!(
        post(
            &format!("/settings/account/sign-ins/{other}/end"),
            &here,
            ""
        )
        .0,
        303
    );
    assert!(!signed_in(&phone), "the other browser is signed out");
    assert!(signed_in(&here));

    // Changing the password needs the current one.
    let (status, _, page) = post(
        "/settings/account/password",
        &here,
        "current=wrong-password-1&password=another+long+passphrase&confirm=another+long+passphrase",
    );
    assert_eq!(status, 422);
    assert!(page.contains("Wrong current password."), "{page}");
    let phone = sign_in(iphone, "a long enough passphrase");
    let (status, _, _) = post(
        "/settings/account/password",
        &here,
        "current=a+long+enough+passphrase&password=another+long+passphrase&confirm=another+long+passphras",
    );
    assert_eq!(status, 422, "a mistyped confirmation is refused");
    let (status, head, _) = post(
        "/settings/account/password",
        &here,
        "current=a+long+enough+passphrase&password=another+long+passphrase&confirm=another+long+passphrase",
    );
    assert_eq!(status, 303, "{head}");
    let renewed = cookie_from(&head).expect("this browser stays signed in");
    assert!(signed_in(&renewed));
    assert!(!signed_in(&phone), "other browsers sign in again");
    sign_in(iphone, "another long passphrase");
}

#[test]
fn first_run_needs_no_setup_for_browsers_or_agents() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let server = start(&data, &config);
    let port = server.port;

    // A new browser is signed in without a prompt, and stays signed in.
    let (status, head) = request(port, "GET", "/", &[], "");
    assert_eq!(status, 303);
    assert!(head.contains("location: /"), "{head}");
    let cookie = cookie_from(&head).expect("an automatic session");
    let (status, _) = request(port, "GET", "/activity", &[("Cookie", &cookie)], "");
    assert_eq!(status, 200);
    let (status, head) = request(port, "GET", "/login", &[], "");
    assert_eq!(status, 303, "no sign-in page while no password is set");
    assert!(cookie_from(&head).is_some());

    // An agent with no token is the guest; a wrong token is still refused.
    let guest = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    assert_eq!(request(port, "POST", "/mcp", &guest, INITIALIZE).0, 200);
    assert_eq!(
        request(
            port,
            "POST",
            "/mcp",
            &mcp_headers("Bearer ask_agent_nope", &[]),
            INITIALIZE
        )
        .0,
        401
    );
    assert!(
        agent_speak(&["guest", "disable"], &data, None)
            .status
            .success()
    );
    assert_eq!(request(port, "POST", "/mcp", &guest, INITIALIZE).0, 401);

    // Setting a password signs every browser out and brings the prompt back.
    assert!(
        agent_speak(&["user", "password", "--stdin"], &data, Some("eight888\n"))
            .status
            .success()
    );
    let (status, head) = request(port, "GET", "/activity", &[("Cookie", &cookie)], "");
    assert_eq!(status, 303);
    assert!(head.contains("location: /login"));
    assert_eq!(request(port, "GET", "/login", &[], "").0, 200);
}

/// A receive-only audio offer shaped like Chrome's.
const BROWSER_OFFER: &str = "v=0\r
o=- 4611731400430051336 2 IN IP4 127.0.0.1\r
s=-\r
t=0 0\r
a=group:BUNDLE 0\r
a=extmap-allow-mixed\r
a=msid-semantic: WMS\r
m=audio 9 UDP/TLS/RTP/SAVPF 111\r
c=IN IP4 0.0.0.0\r
a=rtcp:9 IN IP4 0.0.0.0\r
a=ice-ufrag:Fx2b\r
a=ice-pwd:k3J9yZ0Qe1mVb7rT5uW2pL8c\r
a=ice-options:trickle\r
a=fingerprint:sha-256 6B:8B:5D:EA:59:04:20:23:29:C8:87:1C:CC:87:32:BE:DD:8C:66:A5:8E:50:55:EA:8C:D3:B6:5C:09:5E:D6:BC\r
a=setup:actpass\r
a=mid:0\r
a=recvonly\r
a=rtcp-mux\r
a=rtpmap:111 opus/48000/2\r
a=rtcp-fb:111 transport-cc\r
a=fmtp:111 minptime=10;useinbandfec=1\r
";

#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "uses stand-in outputs, which only debug builds read"
)]
fn browsers_become_devices_and_listen_with_their_own_credential() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    // Debug logging, so the log check at the end has something to look at.
    std::fs::write(
        &config,
        INERT_PROFILE.replace(r#"level = "error""#, r#"level = "debug""#),
    )
    .unwrap();
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let origin = origin.as_str();
    let form = |cookie: &str| {
        vec![
            ("Cookie", cookie.to_owned()),
            ("Origin", origin.to_owned()),
            (
                "Content-Type",
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ]
    };
    let post = |path: &str, headers: &[(&str, String)], body: &str| {
        let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        exchange(port, "POST", path, &headers, body)
    };
    let get = |path: &str, cookie: &str| exchange(port, "GET", path, &[("Cookie", cookie)], "");
    let location = |head: &str| {
        head.lines()
            .find_map(|line| line.strip_prefix("location: "))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };

    // "Listen on this device": a new browser is signed in automatically
    // (no password set), asked for a name, and gets a device cookie.
    let (status, head, _) = get("/listen", "");
    assert_eq!(status, 303);
    let session = cookie_from(&head).expect("an automatic session");
    let first_session = session.clone();
    let (status, _, page) = get("/listen", &session);
    assert_eq!(status, 200);
    assert!(page.contains("action=\"/listen/device\""), "{page}");
    let (status, _, page) = post("/listen/device", &form(&session), "name=built-in-audio");
    assert_eq!(status, 422, "a server output's ID is taken");
    assert!(page.contains("already the name of a device"), "{page}");
    let (status, _, _) = post("/listen/device", &form(&session), "name=Built-in+AUDIO");
    assert_eq!(status, 422, "so is its display name, in any case");
    let (status, _, _) = post("/listen/device", &form(&session), "name=%01");
    assert_eq!(status, 422, "names are checked");
    // Tags on the user's devices are offered while pairing.
    let (_, _, page) = get("/listen", &session);
    assert!(!page.contains("Add tags"), "no tags yet: {page}");
    let (status, head, _) = post(
        "/listen/device",
        &form(&session),
        "name=phone&tags=pocket&tags=pocket",
    );
    assert_eq!(status, 303, "{head}");
    assert!(
        head.contains("path=/listen; httponly; samesite=strict"),
        "{head}"
    );
    let phone = cookie_from(&head).unwrap();
    assert!(phone.starts_with("ask_device="));

    // The signed-in pages ask which device this browser is (its credential
    // reaches only /listen).
    let (status, head, body) = get("/listen/whoami", &phone);
    assert_eq!(status, 200, "{head}");
    assert!(head.contains("cache-control: no-store"), "{head}");
    assert!(
        body.contains(r#""id":"phone""#) && body.contains(r#""enabled":true"#),
        "{body}"
    );
    assert_eq!(get("/listen/whoami", &session).0, 204, "not a device");
    // Signed in, the listening page is a page of the app's shell, so
    // moving between it and the other pages keeps one document and its
    // sound. The gear goes back to the page it was opened from.
    let signed_in_phone = format!("{session}; {phone}");
    let in_app = exchange(
        port,
        "GET",
        "/listen",
        &[
            ("Cookie", signed_in_phone.as_str()),
            ("HX-Request", "true"),
            ("HX-Current-URL", "http://speaker.local/devices?open=x"),
        ],
        "",
    )
    .2;
    assert!(
        in_app.contains(r#"id="app-main""#) && in_app.contains(r#"id="listen""#),
        "{in_app}"
    );
    assert!(
        in_app.contains(r#"href="/devices?open=x" aria-label="Advanced""#),
        "{in_app}"
    );
    // Opened directly, the gear goes to Activity.
    let direct = get("/listen", &signed_in_phone).2;
    assert!(
        direct.contains(r#"href="/activity" aria-label="Advanced""#),
        "{direct}"
    );
    // From the app, the forms of a browser that isn't a device yet load as
    // a page of their own, since there is no app view to swap in.
    let (status, head, _) = exchange(
        port,
        "GET",
        "/listen",
        &[("Cookie", session.as_str()), ("HX-Request", "true")],
        "",
    );
    assert_eq!(status, 200);
    assert!(head.contains("hx-redirect: /listen"), "{head}");
    let key: i64 = body
        .split(r#""key":"#)
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|key| key.parse().ok())
        .unwrap();
    // Activity puts this browser first when its pages name it (the
    // ask_here hint), with the listening view's own card (which the page
    // fills in); a name that isn't one of the user's browsers is ignored.
    // Without it, everything playing is listed, with a placeholder while
    // idle.
    let here = get("/fragments/activity", &format!("{session}; ask_here=phone")).2;
    assert!(
        here.contains(r#"id="here-heading""#) && here.contains("data-now-card"),
        "{here}"
    );
    assert!(here.contains("Other devices"), "{here}");
    for hint in ["ask_here=stranger", "ask_here="] {
        let plain = get("/fragments/activity", &format!("{session}; {hint}")).2;
        assert!(
            !plain.contains(r#"id="here-heading""#) && plain.contains("Nothing playing."),
            "{plain}"
        );
    }

    // Its switch on Devices: off, then on again. An open page hears of it
    // at once (live status), not at its next load.
    let mut feed = open_feed(port, &session);
    let both = format!("{session}; {phone}");
    assert_eq!(
        post(&format!("/browsers/{key}"), &form(&both), "action=off").0,
        303
    );
    assert!(
        feed_says(&mut feed, "event: devices"),
        "the live feed announces the device change"
    );
    assert!(
        get("/listen/whoami", &phone)
            .2
            .contains(r#""enabled":false"#)
    );
    assert_eq!(
        post(&format!("/browsers/{key}"), &form(&both), "action=on").0,
        303
    );
    assert!(
        get("/listen/whoami", &phone)
            .2
            .contains(r#""enabled":true"#)
    );

    // "This browser", switched on from Devices: a device at once, named
    // after the browser; asking again changes nothing.
    let mut firefox = form(&session);
    firefox.push((
        "User-Agent",
        "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0".into(),
    ));
    let (status, head, body) = post("/listen/this-browser", &firefox, "");
    assert_eq!(status, 201, "{head}");
    assert!(
        body.contains(r#""name":"Firefox on Linux""#)
            && body.contains(r#""id":"firefox-on-linux""#),
        "{body}"
    );
    let laptop = cookie_from(&head).unwrap();
    assert!(head.contains("path=/listen; httponly"), "{head}");
    let (status, _, again) = post(
        "/listen/this-browser",
        &form(&format!("{session}; {laptop}")),
        "",
    );
    assert_eq!(status, 200);
    assert!(again.contains(r#""id":"firefox-on-linux""#), "{again}");
    let (status, _, body) = post("/listen/this-browser", &firefox, "");
    assert_eq!(status, 201);
    assert!(
        body.contains(r#""name":"Firefox on Linux 2""#),
        "a second one gets its own name: {body}"
    );
    assert_eq!(
        post("/listen/this-browser", &form(""), "").0,
        303,
        "sign in first"
    );
    let (_, _, page) = get("/listen", &phone);
    assert!(page.contains("data-device=\"phone\""), "{page}");
    assert!(
        page.contains(">tag: pocket<") && page.contains(r#"id="start""#),
        "{page}"
    );

    // Its feed says what it's playing now: nothing yet. Only the device's
    // own credential opens it.
    let (status, head, body) = exchange_until(port, "/listen/events?text=1", &phone, "\"id\":null");
    assert_eq!(status, 200, "{head}");
    assert!(head.contains("content-type: text/event-stream"), "{head}");
    assert!(
        body.contains("event: now") && body.contains("\"id\":null"),
        "{body}"
    );
    assert_eq!(get("/listen/events", &session).0, 401);

    // Its offers are answered; nothing else's are.
    let sdp = |cookie: &str| {
        vec![
            ("Cookie", cookie.to_owned()),
            ("Origin", origin.to_owned()),
            ("Content-Type", "application/sdp".to_owned()),
        ]
    };
    let (status, head, answer) = post("/listen/offer", &sdp(&phone), BROWSER_OFFER);
    assert_eq!(status, 201, "{head}");
    assert!(head.contains("content-type: application/sdp"), "{head}");
    assert!(head.contains("cache-control: no-store"), "{head}");
    assert!(answer.contains("a=ice-lite") && answer.contains("tcptype passive"));
    // The answer names its session; a closing page's goodbye ends it, and
    // only the device itself can say it.
    let number = head
        .lines()
        .find_map(|line| line.strip_prefix("x-session: "))
        .expect("the answer names its session")
        .trim()
        .to_owned();
    let beacon = |cookie: &str| {
        vec![
            ("Cookie", cookie.to_owned()),
            ("Origin", origin.to_owned()),
            ("Content-Type", "text/plain".to_owned()),
        ]
    };
    assert_eq!(post("/listen/bye", &beacon(&session), &number).0, 401);
    assert_eq!(post("/listen/bye", &beacon(&phone), "nonsense").0, 400);
    assert_eq!(post("/listen/bye", &beacon(&phone), &number).0, 204);
    assert_eq!(post("/listen/offer", &sdp(&session), BROWSER_OFFER).0, 401);
    assert_eq!(
        post(
            "/listen/offer",
            &sdp("ask_device=ask_device_nope"),
            BROWSER_OFFER
        )
        .0,
        401
    );
    let mut bearer = sdp("");
    bearer.push(("Authorization", "Bearer ask_agent_nope".into()));
    assert_eq!(post("/listen/offer", &bearer, BROWSER_OFFER).0, 401);
    let mut text = sdp(&phone);
    text[2].1 = "text/plain".into();
    assert_eq!(post("/listen/offer", &text, BROWSER_OFFER).0, 415);
    let mut elsewhere = sdp(&phone);
    elsewhere[1].1 = "http://elsewhere.example".into();
    assert_eq!(post("/listen/offer", &elsewhere, BROWSER_OFFER).0, 403);
    // Safari sends `Origin: null` under some referrer policies; then the
    // browser's own Sec-Fetch-Site decides.
    let mut opaque = sdp(&phone);
    opaque[1].1 = "null".into();
    opaque.push(("Sec-Fetch-Site", "same-origin".into()));
    assert_eq!(post("/listen/offer", &opaque, BROWSER_OFFER).0, 201);
    opaque[3].1 = "cross-site".into();
    assert_eq!(post("/listen/offer", &opaque, BROWSER_OFFER).0, 403);
    opaque.pop();
    assert_eq!(post("/listen/offer", &opaque, BROWSER_OFFER).0, 403);
    let video = BROWSER_OFFER.replace("m=audio", "m=video");
    assert_eq!(post("/listen/offer", &sdp(&phone), &video).0, 400);
    let huge = format!("{BROWSER_OFFER}{}", "a=x\r\n".repeat(14_000));
    assert_eq!(post("/listen/offer", &sdp(&phone), &huge).0, 413);

    // The page reports its state and diagnostics.
    let json = |cookie: &str| {
        vec![
            ("Cookie", cookie.to_owned()),
            ("Origin", origin.to_owned()),
            ("Content-Type", "application/json".to_owned()),
        ]
    };
    let report = r#"{"state":"needs_tap","output":null,"events":["12:00:00 speech: play() failed: NotAllowedError"]}"#;
    assert_eq!(post("/listen/report", &json(&phone), report).0, 204);
    assert_eq!(
        post("/listen/report", &json(&phone), r#"{"state":"ready"}"#).0,
        204
    );
    assert_eq!(
        post("/listen/report", &json(&phone), r#"{"state":"asleep"}"#).0,
        400
    );
    assert_eq!(post("/listen/report", &json(&phone), "not json").0, 400);
    // The reported output name is untrusted text: control
    // characters go, it is cut to 128 characters, and Devices shows it escaped.
    let output = format!("<b>Bo\\u0007se</b>{}", "x".repeat(300));
    let named = format!(r#"{{"state":"ready","output":"{output}"}}"#);
    assert_eq!(post("/listen/report", &json(&phone), &named).0, 204);
    let (_, _, page) = get("/devices", &session);
    let shown = format!("&#60;b&#62;Bose&#60;/b&#62;{}", "x".repeat(128 - 11));
    assert!(page.contains(&shown), "{page}");
    assert!(
        !page.contains(&format!("{shown}x")),
        "cut to 128 characters"
    );
    assert!(!page.contains("<b>Bo"), "shown escaped");
    assert_eq!(post("/listen/report", &json(&session), report).0, 401);
    let flood = format!(r#"{{"state":"ready","events":["{}"]}}"#, "x".repeat(20_000));
    assert_eq!(post("/listen/report", &json(&phone), &flood).0, 413);

    // "Add a device": a code for a browser that isn't signed in.
    let (status, head, page) = post("/devices/add", &form(&session), "");
    assert_eq!(status, 200, "{head}");
    assert!(head.contains("cache-control: no-store"));
    assert!(page.contains("<svg"), "a QR code");
    // Done goes back to where Add was pressed: Activity, or Devices.
    assert!(
        page.contains(r#"<a class="button" href="/">Done</a>"#),
        "{page}"
    );
    let (_, _, from_devices) = post("/devices/add", &form(&session), "from=devices");
    assert!(
        from_devices.contains(r#"<a class="button" href="/devices">Done</a>"#),
        "{from_devices}"
    );
    let code = page
        .split("class=\"code\">")
        .nth(1)
        .and_then(|rest| rest.split('<').next())
        .unwrap()
        .to_owned();
    assert!(
        page.contains(&format!("<code>http://127.0.0.1:{port}/listen</code>")),
        "{page}"
    );
    let stranger = |body: &str| {
        let headers = [
            ("Origin", origin.to_owned()),
            (
                "Content-Type",
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ];
        post("/listen/code", &headers, body)
    };
    let (status, _, _) = stranger(&format!("code={code}&name=%01"));
    assert_eq!(status, 422, "a bad name doesn't spend the code");
    let (status, head, _) = stranger(&format!("code={}&name=tablet", code.to_lowercase()));
    assert_eq!(status, 303, "{head}");
    let tablet = cookie_from(&head).unwrap();
    let (status, _, page) = stranger(&format!("code={code}&name=other"));
    assert_eq!(status, 422, "a code works once");
    assert!(page.contains("works once"), "{page}");
    assert_eq!(post("/listen/offer", &sdp(&tablet), BROWSER_OFFER).0, 201);

    // Failed attempts are rate-limited per address. The
    // reused code above was the first failure; after three free ones, even a
    // valid code waits.
    for wrong in ["AAAAAAAAAA", "BBBBBBBBBB", "CCCCCCCCCC"] {
        let (status, _, page) = stranger(&format!("code={wrong}&name=guess"));
        assert_eq!(status, 422);
        assert!(page.contains("A code works once"), "{page}");
    }
    let (_, _, page) = post("/devices/add", &form(&session), "");
    let fresh = page
        .split("class=\"code\">")
        .nth(1)
        .and_then(|rest| rest.split('<').next())
        .unwrap()
        .to_owned();
    let (status, _, page) = stranger(&format!("code={fresh}&name=patient"));
    assert_eq!(status, 422);
    assert!(page.contains("Too many tries"), "{page}");
    // The refused try didn't spend the code: it works once the wait is over.
    std::thread::sleep(Duration::from_millis(1_100));
    let (status, head, _) = stranger(&format!("code={fresh}&name=patient"));
    assert_eq!(status, 303, "{head}");

    // Signing out doesn't stop a device listening.
    assert!(
        agent_speak(&["user", "password", "--stdin"], &data, Some("eight888\n"))
            .status
            .success()
    );
    assert_eq!(get("/", &session).0, 303, "signed out");
    // A browser that isn't a device signs in on the phone page, or uses a
    // code (ListenSignIn board); sign-in comes back here.
    let (_, _, page) = get("/listen", "");
    assert!(
        page.contains("name=\"next\" value=\"/listen\"") && page.contains("Use a code"),
        "{page}"
    );
    assert!(
        get("/listen?with=code", "")
            .2
            .contains("action=\"/listen/code\"")
    );
    let login = [
        ("Origin", origin.to_owned()),
        (
            "Content-Type",
            "application/x-www-form-urlencoded".to_owned(),
        ),
    ];
    let (status, head, _) = post("/login", &login, "name=admin&password=wrong&next=/listen");
    assert_eq!(
        (status, location(&head)),
        (303, "/listen?error=signin".into())
    );
    assert!(
        get("/listen?error=signin", "")
            .2
            .contains("Wrong password.")
    );
    let (status, head, _) = post(
        "/login",
        &login,
        "name=admin&password=eight888&next=/listen",
    );
    assert_eq!((status, location(&head)), (303, "/listen".into()), "{head}");
    let (_, _, page) = get("/listen", &tablet);
    assert!(
        page.contains("data-device=\"tablet\"") && !page.contains("manage-link"),
        "a device added with a code has no way into the admin pages: {page}"
    );
    assert_eq!(post("/listen/offer", &sdp(&phone), BROWSER_OFFER).0, 201);

    // Sign in again; rename, retag and remove.
    let (status, head, _) = post(
        "/login",
        &[
            ("Origin", origin.to_owned()),
            (
                "Content-Type",
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ],
        "name=admin&password=eight888",
    );
    assert_eq!(status, 303, "{head}");
    let session = cookie_from(&head).unwrap();
    assert_eq!(
        post("/devices/tablet/rename", &form(&session), "name=phone").0,
        422
    );
    assert_eq!(
        post(
            "/devices/tablet/rename",
            &form(&session),
            "name=built-in-audio"
        )
        .0,
        422
    );
    assert_eq!(
        post("/devices/tablet/rename", &form(&session), "name=pad").0,
        303
    );
    assert_eq!(
        post(
            "/devices/pad/tags",
            &form(&session),
            "tags=kitchen%2C+default"
        )
        .0,
        303
    );
    assert_eq!(post("/devices/nothing/remove", &form(&session), "").0, 404);
    assert_eq!(post("/devices/phone/remove", &form(&session), "").0, 303);
    assert_eq!(post("/listen/offer", &sdp(&phone), BROWSER_OFFER).0, 401);
    let (_, _, page) = get("/listen", &phone);
    assert!(
        !page.contains("data-device"),
        "a removed device is asked to set up again"
    );
    assert_eq!(
        post("/listen/offer", &sdp(&tablet), BROWSER_OFFER).0,
        201,
        "renamed, still listening"
    );

    // "Remove this device", from the device itself.
    let (status, head, _) = post("/listen/forget", &form(&tablet), "");
    assert_eq!((status, location(&head)), (303, "/listen".into()), "{head}");
    assert!(head.contains("max-age=0"), "{head}");
    assert_eq!(post("/listen/offer", &sdp(&tablet), BROWSER_OFFER).0, 401);

    server.assert_log_free_of(&[
        &first_session,
        &session,
        &phone,
        &laptop,
        &tablet,
        &code,
        "eight888",
    ]);
}

#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "uses stand-in outputs, which only debug builds read"
)]
fn the_web_ui_pages_and_their_actions() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let get = |path: &str| exchange(port, "GET", path, &[("Cookie", session.as_str())], "");
    let post = |path: &str, body: &str| {
        exchange(
            port,
            "POST",
            path,
            &[
                ("Cookie", session.as_str()),
                ("Origin", origin.as_str()),
                ("Content-Type", "application/x-www-form-urlencoded"),
            ],
            body,
        )
    };
    let location = |head: &str| {
        head.lines()
            .find_map(|line| line.strip_prefix("location: "))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };

    // The setup guide shows until there is somewhere to hear speech and an
    // agent has connected. A fresh server has this computer's output and
    // accepts agents without a key, but no agent has called yet, so the
    // guide shows.
    let guide = get("/activity").2;
    assert!(
        guide.contains("Let&#39;s get your agents talking") && guide.contains("Without a key"),
        "{guide}"
    );
    // "Without a key" turns guests on and shows the command for an agent
    // without one.
    let (status, head, _) = post("/agents/guests", "on=1&from=setup");
    assert_eq!(
        (status, location(&head)),
        (303, "/activity?connect=keyless".into()),
        "{head}"
    );
    let keyless = get("/activity?connect=keyless").2;
    assert!(
        keyless.contains(&format!(
            "claude mcp add --scope user --transport http agent-speak http://127.0.0.1:{port}/mcp"
        )) && !keyless.contains("Bearer"),
        "{keyless}"
    );
    // "Skip setup" is remembered by this browser only.
    let (status, head, _) = post("/setup/skip", "");
    assert_eq!(
        (status, location(&head)),
        (303, "/activity".into()),
        "{head}"
    );
    assert!(
        head.contains("set-cookie: ask_setup=skipped; path=/; samesite=strict"),
        "{head}"
    );
    let skipped = exchange(
        port,
        "GET",
        "/",
        &[("Cookie", &format!("{session}; ask_setup=skipped"))],
        "",
    )
    .2;
    assert!(!skipped.contains("Let&#39;s get your agents talking"));
    assert!(
        get("/activity")
            .2
            .contains("Let&#39;s get your agents talking"),
        "other browsers still see it"
    );
    // Once an agent without a key has called, the guide is done.
    let _agent = mcp_session(port, "/mcp", None);
    assert!(
        !get("/activity")
            .2
            .contains("Let&#39;s get your agents talking")
    );

    // Every page renders, with no inline script or style (the CSP forbids
    // them).
    for (path, expected) in [
        ("/activity", r#"id="activity""#),
        ("/w/default", r#"id="activity""#),
        ("/history", "Didn&#39;t play"),
        ("/devices", "Add device"),
        ("/agents", "Anonymous agents"),
        ("/sounds", "Add soundboard"),
        ("/settings", "Activity log"),
        ("/w/default/settings", "Activity log"),
        ("/fragments/activity", "Nothing playing"),
        ("/fragments/stop", "Stop all, nothing playing"),
    ] {
        let (status, _, page) = get(path);
        assert_eq!(status, 200, "{path}");
        assert!(page.contains(expected), "{path}: {page}");
        assert!(!page.contains("<script>"), "{path} has inline script");
        assert!(!page.contains(" style="), "{path} has inline style");
    }
    // Pages speak the browser's language when they have it, and the
    // language menu's choice (the `lang` cookie) over that; either way the
    // page says which, and its scripts get their words in it.
    let chinese = exchange(
        port,
        "GET",
        "/devices",
        &[
            ("Cookie", session.as_str()),
            ("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8"),
        ],
        "",
    );
    assert!(
        chinese.1.contains("content-language: zh-cn"),
        "{}",
        chinese.1
    );
    assert!(chinese.2.contains(r#"<html lang="zh-CN" dir="ltr">"#) && chinese.2.contains(">设备<"));
    assert!(
        chinese.2.contains(r#""show-all":"#),
        "the scripts' messages"
    );
    let chosen = exchange(
        port,
        "GET",
        "/devices",
        &[
            ("Cookie", &format!("{session}; lang=en")),
            ("Accept-Language", "zh-CN"),
        ],
        "",
    );
    assert!(chosen.2.contains(r#"<html lang="en" dir="ltr">"#) && chosen.2.contains(">Devices<"));
    // Arabic pages run right to left.
    let arabic = exchange(
        port,
        "GET",
        "/devices",
        &[("Cookie", session.as_str()), ("Accept-Language", "ar")],
        "",
    );
    assert!(
        arabic.2.contains(r#"<html lang="ar" dir="rtl">"#),
        "{}",
        arabic.2
    );

    // One app: every page has the shell (boosted navigation that swaps only
    // #app-main, the player and its audio elements, Stop all); the phone
    // page still links back.
    let (_, _, page) = get("/devices");
    assert!(
        page.contains(r##"hx-select="#app-main""##) && page.contains(r#"id="app-main""#),
        "{page}"
    );
    assert!(page.contains("/player.js") && page.contains(r#"<audio id="speech""#));
    // Pages load their files from an address that names this build, so a
    // browser keeps them until an upgrade and never runs old ones after it.
    let at = page.find("/assets/").expect("versioned files");
    let version = &page[at + "/assets/".len()..][..12];
    for file in [
        "player.js",
        "app.css",
        "vendor/webawesome/webawesome.js",
        "fonts/inter.woff2",
    ] {
        let (status, head, _) = get(&format!("/assets/{version}/{file}"));
        assert_eq!(status, 200, "{file}");
        assert!(
            head.contains("cache-control: public, max-age=31536000, immutable"),
            "{file}: {head}"
        );
    }
    // A page from an older build gets today's file, not to be kept.
    let (status, head, _) = get("/assets/000000000000/app.css");
    assert_eq!(status, 200);
    assert!(head.contains("cache-control: no-cache"), "{head}");
    assert!(
        page.contains(r#"class="stop-all""#) && page.contains(" disabled"),
        "{page}"
    );
    // The full app and the listen page lead to each other: the header's
    // Listen page button, and the listen page's gear (Advanced).
    assert!(page.contains(r#"href="/listen""#), "{page}");
    assert_eq!(get("/static/player.js").0, 200);
    let listen = get("/listen").2;
    assert!(
        listen.contains(r#"href="/activity" aria-label="Advanced""#),
        "{listen}"
    );
    // Its appearance is a header button; it has no settings of its own.
    assert!(
        listen.contains("data-theme-cycle") && !listen.contains("data-show-view"),
        "{listen}"
    );
    // The pages' fonts are served from the binary.
    let (status, head, _) = get("/static/fonts/inter.woff2");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: font/woff2"));
    // A first visit keeps its query through the automatic sign-in.
    let (status, head, _) = exchange(port, "GET", "/devices?open=out-x", &[], "");
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/devices?open=out-x");

    // Stop and skip work from a form or from htmx.
    assert_eq!(post("/stop", "").0, 303);
    let (status, _, _) = exchange(
        port,
        "POST",
        "/stop",
        &[
            ("Cookie", session.as_str()),
            ("Origin", origin.as_str()),
            ("HX-Request", "true"),
        ],
        "",
    );
    assert_eq!(status, 204);

    // Connecting an agent shows each tool's command once, with the key.
    let (status, head, page) = post("/agents", "name=laptop-claude");
    assert_eq!(status, 200);
    assert!(head.contains("cache-control: no-store"));
    assert!(page.contains("Connect “laptop-claude”"), "{page}");
    // User scope: the agent works in every project, not only the folder
    // the command ran in (Claude Code's default).
    assert!(page.contains("claude mcp add --scope user --transport http agent-speak"));
    assert!(page.contains("--bearer-token-env-var AGENT_SPEAK_TOKEN"));
    assert!(page.contains("Bearer ask_agent_"));
    let (_, _, page) = get("/agents");
    assert!(page.contains("laptop-claude") && !page.contains("ask_agent_"));
    assert!(page.contains("Not used yet"));
    assert_eq!(post("/agents", "name=laptop-claude").0, 422);
    assert_eq!(post("/agents", "name=ci-runner").0, 200);
    assert_eq!(post("/agents/ci-runner/remove", "").0, 303);
    assert!(!get("/agents").2.contains(">ci-runner<"));
    // Anonymous agents: a switch on each workspace's Agents tab.
    let (status, head, _) = post("/workspaces/default/guests", "on=0");
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/agents");
    assert!(
        get("/agents")
            .2
            .contains(r#"<wa-switch data-bind="on" aria-labelledby="guests-label"></wa-switch>"#)
    );

    // No System default device: the OS's default output is marked, and it
    // starts on while no output has settings; other hardware starts off.
    let (_, _, page) = get("/devices");
    assert_eq!(page.matches("System default").count(), 1, "{page}");
    assert!(
        !page.contains(">this-computer<"),
        "no System default device"
    );
    // Shown by display name (the OS's name until one is given), with the ID
    // agents use beside it.
    assert!(page.contains("Built-in Audio") && page.contains("HDMI Output"));
    assert!(
        page.contains("<span class=\"device-id\">built-in-audio</span>"),
        "{page}"
    );

    // Server outputs: tag, rename, switch off, hide. Each change comes back
    // to the page it was made on, with the device's pop-up open.
    let (status, head, _) = post("/outputs/builtin", "action=tags&value=desk");
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/devices?open=out-builtin");
    let (_, head, _) = post("/outputs/builtin", "from=settings&action=tags&pick=office");
    assert_eq!(location(&head), "/settings?open=out-builtin");
    assert_eq!(
        post(
            "/outputs/builtin",
            "action=rename&value=Desk+Speakers&id=desk-speakers"
        )
        .0,
        303
    );
    let (_, _, page) = get("/devices?open=out-builtin");
    assert!(
        page.contains(r#"id="dlg-out-builtin" class="item-dialog" label="Desk Speakers" open"#)
            && page.contains(r#"name="id" value="desk-speakers""#)
            && page.contains(r#"<span class="tag-chip">office<"#),
        "{page}"
    );
    assert_eq!(post("/outputs/builtin", "action=tags&remove=office").0, 303);
    assert!(!get("/devices").2.contains(">office<"));
    let (_, head, _) = post("/outputs/builtin", "action=tags&value=Bad_Tag");
    assert!(location(&head).contains("error=tag"));
    let (_, head, _) = post("/outputs/builtin", "action=rename&value=Desk&id=bad+name");
    assert!(location(&head).contains("error=name"));
    // A display name can't repeat another device's, in any case.
    let (_, head, _) = post(
        "/outputs/builtin",
        "action=rename&value=hdmi+output&id=desk-speakers",
    );
    assert!(location(&head).contains("error=label"));
    // The display name changes freely; the ID stays.
    assert_eq!(
        post(
            "/outputs/builtin",
            "action=rename&value=Desk&id=desk-speakers"
        )
        .0,
        303
    );
    assert!(get("/devices").2.contains(">Desk<"));
    assert_eq!(post("/outputs/builtin", "action=off").0, 303);
    assert!(get("/devices").2.contains("Off for every workspace"));
    // Hidden outputs leave the tab and stay in Settings, marked.
    assert_eq!(post("/outputs/builtin", "action=hide").0, 303);
    assert!(!get("/devices").2.contains(r#"data-name="desk-speakers""#));
    assert!(
        get("/settings")
            .2
            .contains(r#"Off<span class="sep">·</span>Hidden"#)
    );
    assert_eq!(post("/outputs/builtin", "action=on").0, 303);
    assert!(
        get("/devices").2.contains(r#"data-name="desk-speakers""#),
        "on also unhides"
    );
    assert_eq!(post("/outputs/nope", "action=on").0, 404);

    // Each group has a switch in Settings; off hides its devices, and it's
    // kept in the database.
    let (status, head, _) = post("/devices/groups", "group=this-computer&action=off");
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/settings?open=devices");
    assert!(!get("/settings").2.contains(r#"id="lib-out-builtin""#));
    assert!(!data.join("settings.toml").exists());
    assert_eq!(post("/devices/groups", "group=browsers&action=off").0, 303);
    // Play test answers where it plays; with both groups off, nowhere.
    let play_test = || {
        exchange(
            port,
            "POST",
            "/test",
            &[
                ("Cookie", session.as_str()),
                ("Origin", origin.as_str()),
                ("HX-Request", "true"),
            ],
            "",
        )
    };
    let (status, _, body) = play_test();
    assert_eq!(status, 200);
    assert!(
        body.contains("No device ready") && body.contains(r#"href="/devices""#),
        "{body}"
    );
    assert_eq!(post("/test", "").0, 303, "without htmx, back to Activity");
    assert_eq!(post("/devices/groups", "group=kitchen&action=off").0, 400);
    assert_eq!(
        post("/devices/groups", "group=this-computer&action=on").0,
        303
    );
    assert_eq!(post("/devices/groups", "group=browsers&action=on").0, 303);
    // Switched off, its devices left the workspace: add the output back.
    assert!(!get("/devices").2.contains(r#"data-name="desk-speakers""#));
    assert_eq!(
        post("/workspaces/default/device", "item=desk-speakers&on=1").0,
        303
    );
    let (_, _, body) = play_test();
    assert!(body.contains("Playing on Desk"), "by display name: {body}");
    // Activity and History are per workspace: the test played in the
    // default, so another workspace has nothing.
    assert_eq!(post("/workspaces", "name=Quiet&slug=").0, 303);
    let waited = std::time::Instant::now() + WAIT;
    while get("/history").2.contains("Nothing here.") && std::time::Instant::now() < waited {
        std::thread::sleep(Duration::from_millis(50));
    }
    let page = get("/history").2;
    assert!(!page.contains("Nothing here."), "{page}");
    assert!(get("/w/quiet/history").2.contains("Nothing here."));
    assert!(
        get("/w/quiet/fragments/activity")
            .2
            .contains("Nothing yet.")
    );

    // Engines: our engines are listed, and the
    // browser can only name one of them.
    let page = get("/settings?open=engines").2;
    for name in ["eSpeak NG", "Pocket TTS", "OpenAI-compatible"] {
        assert!(page.contains(name), "{page}");
    }
    assert_eq!(
        post("/settings/engines/some-other-engine/install", "").0,
        404
    );
    assert_eq!(post("/settings/engines/espeak-ng/run", "").0, 404);

    // History, per workspace (Settings › History): "Keep speech text",
    // then for a choice of time. A change comes back to its card.
    let (status, head, _) = post("/workspaces/default/history", "keep_text=1");
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/settings?open=history");
    assert_eq!(
        post("/workspaces/default/history", "retention=604800").0,
        303
    );
    let (_, _, page) = get("/settings?open=history");
    assert!(
        page.contains(r#"<wa-switch data-bind="keep_text" aria-labelledby="keep-text" checked>"#)
            && page.contains(r#"aria-label="Keep for" value="604800""#),
        "{page}"
    );

    // The live feed is a Server-Sent Events stream.
    let (status, head, _) = exchange_until(port, "/events", &session, "\r\n\r\n");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/event-stream"), "{head}");

    // History is kept with each workspace and survives a restart; the
    // user's profile is never written.
    assert_eq!(std::fs::read_to_string(&config).unwrap(), INERT_PROFILE);
    drop(server);
    let restart = || {
        let server = start(&data, &config);
        let port = server.port;
        let (_, head, _) = exchange(port, "GET", "/", &[], "");
        let session = cookie_from(&head).unwrap();
        let (_, _, page) = exchange(
            port,
            "GET",
            "/settings?open=history",
            &[("Cookie", session.as_str())],
            "",
        );
        (server, page)
    };
    let (server, page) = restart();
    assert!(
        page.contains(r#"aria-label="Keep for" value="604800""#),
        "{page}"
    );
    drop(server);

    // An earlier version's settings.toml is imported once and renamed; its
    // server-wide History is carried over to every workspace.
    std::fs::write(
        data.join("settings.toml"),
        "[history]\nkeep_text = true\nretention_seconds = 3600\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            data.join("settings.toml"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    let (server, page) = restart();
    assert!(
        page.contains(r#"aria-label="Keep for" value="3600""#),
        "{page}"
    );
    assert!(!data.join("settings.toml").exists());
    assert!(data.join("settings.toml.imported").exists());
    drop(server);
}

/// Open a streaming response and read it until `needle` arrives.
fn exchange_until(port: u16, path: &str, cookie: &str, needle: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n\r\n"
    )
    .unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    let mut received = Vec::new();
    let mut buffer = [0_u8; 4096];
    while !String::from_utf8_lossy(&received).contains(needle)
        && std::time::Instant::now() < deadline
    {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => received.extend_from_slice(&buffer[..read]),
            Err(_) => {}
        }
    }
    let text = String::from_utf8_lossy(&received).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (status, head.to_ascii_lowercase(), rest.to_owned())
}

/// A signed-in page's live feed, once its first bytes arrived.
fn open_feed(port: u16, session: &str) -> TcpStream {
    let mut feed = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        feed,
        "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {session}\r\n\r\n"
    )
    .unwrap();
    feed.set_read_timeout(Some(WAIT)).unwrap();
    let mut first = [0_u8; 64];
    assert!(feed.read(&mut first).unwrap() > 0, "the feed is open");
    feed
}

/// Whether an event with this `event:` line arrives on the feed, with a data
/// line: browsers drop events whose data is empty.
fn feed_says(feed: &mut TcpStream, line: &str) -> bool {
    let deadline = std::time::Instant::now() + WAIT;
    let mut received = String::new();
    let mut buffer = [0_u8; 4096];
    feed.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    while std::time::Instant::now() < deadline {
        if let Ok(read) = feed.read(&mut buffer) {
            if read == 0 {
                return false;
            }
            received.push_str(&String::from_utf8_lossy(&buffer[..read]));
            let dispatched = received.split("\n\n").any(|event| {
                let lines: Vec<&str> = event.lines().collect();
                lines.contains(&line)
                    && lines.iter().any(|seen| {
                        seen.strip_prefix("data:")
                            .is_some_and(|data| !data.trim().is_empty())
                    })
            });
            if dispatched {
                return true;
            }
        }
    }
    false
}

/// An open live feed (a signed-in page left open) doesn't hold up an
/// orderly shutdown.
#[cfg(unix)]
#[test]
fn shutdown_ends_open_live_feeds() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let mut server = start(&data, &config);
    let port = server.port;
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let mut feed = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        feed,
        "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {session}\r\n\r\n"
    )
    .unwrap();
    feed.set_read_timeout(Some(WAIT)).unwrap();
    let mut first = [0_u8; 64];
    assert!(feed.read(&mut first).unwrap() > 0, "the feed is open");

    let pid = libc::pid_t::try_from(server.child.id()).unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        assert!(
            started.elapsed() < WAIT,
            "the server is still waiting on the open feed"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One MCP session at `path`: initialize, then each call returns the body.
fn mcp_session(port: u16, path: &str, bearer: Option<&str>) -> impl Fn(&str) -> (u16, String) {
    let mut headers = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        (
            "Accept".to_owned(),
            "application/json, text/event-stream".to_owned(),
        ),
    ];
    if let Some(bearer) = bearer {
        headers.push(("Authorization".to_owned(), bearer.to_owned()));
    }
    let send = {
        let (path, headers) = (path.to_owned(), headers.clone());
        move |extra: &[(String, String)], body: &str| {
            let all: Vec<(&str, &str)> = headers
                .iter()
                .chain(extra)
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            exchange(port, "POST", &path, &all, body)
        }
    };
    let (status, head, body) = send(&[], INITIALIZE);
    assert_eq!(status, 200, "{path}: {head}{body}");
    let id = head
        .lines()
        .find_map(|line| line.strip_prefix("mcp-session-id: "))
        .map(|id| id.trim().to_owned());
    let session: Vec<(String, String)> = id
        .map(|id| vec![("Mcp-Session-Id".to_owned(), id)])
        .unwrap_or_default();
    send(
        &session,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    move |call: &str| {
        let (status, _, body) = send(&session, call);
        (status, body)
    }
}

fn capabilities_call(workspace: Option<&str>) -> String {
    let arguments = match workspace {
        Some(slug) => format!(r#"{{"workspace":"{slug}"}}"#),
        None => "{}".to_owned(),
    };
    format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"get_audio_capabilities","arguments":{arguments}}}}}"#
    )
}

/// A call's workspace comes from the address, else the
/// `workspace` argument, else the default; the agent's assignments are
/// the boundary. Managed on the Workspaces tab.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "uses stand-in outputs, which only debug builds read"
)]
fn workspaces_scope_agent_calls_by_address_argument_and_assignment() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let created = agent_speak(&["token", "create", "ci"], &data, None);
    let bearer = format!(
        "Bearer {}",
        String::from_utf8(created.stdout).unwrap().trim()
    );
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let get = |path: &str| exchange(port, "GET", path, &[("Cookie", session.as_str())], "");
    let post = |path: &str, body: &str| {
        exchange(
            port,
            "POST",
            path,
            &[
                ("Cookie", session.as_str()),
                ("Origin", origin.as_str()),
                ("Content-Type", "application/x-www-form-urlencoded"),
            ],
            body,
        )
    };

    let location = |head: &str| {
        head.lines()
            .find_map(|line| line.strip_prefix("location: "))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };

    // A new workspace: the slug comes from the name and is its address.
    // Its pages are under /w/<id>; the default's are the plain ones.
    let (status, head, _) = post("/workspaces", "name=Blog+site&slug=");
    assert_eq!(status, 303, "{head}");
    assert_eq!(location(&head), "/w/blog-site/settings");
    let page = get("/w/blog-site/settings").2;
    assert!(
        page.contains(&format!("{origin}/mcp/w/blog-site</pre>")),
        "{page}"
    );
    assert!(
        page.contains(r#"<span class="ws-name">Blog site</span>"#),
        "{page}"
    );
    assert!(
        get("/settings").2.contains(&format!("{origin}/mcp</pre>")),
        "the default's address"
    );
    assert_eq!(get("/w/no-such-workspace/devices").0, 404);

    // The plain address: the default, and the workspaces it may name.
    let plain = mcp_session(port, "/mcp", Some(&bearer));
    let (_, body) = plain(&capabilities_call(None));
    assert!(body.contains(r#""workspace":{"id":"default""#), "{body}");
    assert!(!body.contains("blog-site"), "not assigned yet: {body}");
    let (_, body) = plain(&capabilities_call(Some("blog-site")));
    assert!(body.contains("unknown_workspace"), "{body}");
    let pinned = mcp_session(port, "/mcp/w/blog-site", Some(&bearer));
    assert!(
        pinned(&capabilities_call(None))
            .1
            .contains("unknown_workspace")
    );

    // Added on its Agents tab, the address and the argument work.
    let (status, head, _) = post("/workspaces/blog-site/agent", "item=ci&on=1");
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/w/blog-site/agents");
    let (_, body) = pinned(&capabilities_call(None));
    assert!(body.contains(r#""workspace":{"id":"blog-site""#), "{body}");
    assert!(
        !body.contains(r#""workspaces""#),
        "a pinned address lists none: {body}"
    );
    let (_, body) = plain(&capabilities_call(Some("blog-site")));
    assert!(body.contains(r#""workspace":{"id":"blog-site""#), "{body}");
    // The address wins and says so.
    assert!(
        pinned(&capabilities_call(Some("default")))
            .1
            .contains("workspace_pinned")
    );

    // Anonymous agents: per workspace.
    let guest = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    assert_eq!(request(port, "POST", "/mcp", &guest, INITIALIZE).0, 200);
    assert_eq!(
        request(port, "POST", "/mcp/w/blog-site", &guest, INITIALIZE).0,
        401
    );
    assert_eq!(post("/workspaces/blog-site/guests", "on=1").0, 303);
    assert_eq!(
        request(port, "POST", "/mcp/w/blog-site", &guest, INITIALIZE).0,
        200
    );
    assert_eq!(
        request(port, "POST", "/mcp/w/Not_A_Slug", &guest, INITIALIZE).0,
        404
    );

    // Connect agent on a workspace's tab: the command names the
    // workspace's address. "Only this workspace" limits the key to it.
    let (status, _, page) = post("/w/blog-site/agents", "name=pinned&limit=1");
    assert_eq!(status, 200);
    assert!(
        page.contains(&format!("agent-speak {origin}/mcp/w/blog-site")),
        "{page}"
    );
    assert!(
        get("/w/blog-site/agents")
            .2
            .contains(r#"title="Limited to Blog site""#)
    );
    // Without the limit, the new key starts in that workspace only.
    assert_eq!(post("/w/blog-site/agents", "name=writer").0, 200);
    let card = r#"<span class="name">writer</span>"#;
    assert!(get("/w/blog-site/agents").2.contains(card));
    assert!(!get("/agents").2.contains(card));

    // Voice: a workspace starts with the voice of the one it was made
    // from: here OS default, which nothing speaks for. As the current
    // choice it stays shown (greyed out it would show blank), with a note
    // that it can't speak; choosing it again is refused, and only an
    // installed engine can be chosen.
    let page = get("/w/blog-site/settings").2;
    assert!(
        page.contains(r#"<wa-select data-bind="engine" aria-label="Engine" value="profile">"#)
            && page.contains(r#"<wa-option value="profile">OS default</wa-option>"#)
            && page.contains("OS default can&#39;t speak. Choose an engine."),
        "{page}"
    );
    let (status, _, page) = post("/workspaces/blog-site/voice", "engine=espeak-ng");
    assert_eq!(status, 422);
    assert!(page.contains("espeak-ng isn't installed"), "{page}");
    let (status, _, page) = post("/workspaces/blog-site/voice", "engine=profile");
    assert_eq!(status, 422);
    assert!(page.contains("OS default can"), "{page}");

    // A device switched off itself stays under Add device, its state
    // beside it.
    let item = |page: &str, name: &str| {
        let start = page.find(&format!(r#"data-field="item">{name}<"#))?;
        let end = start + page[start..].find("</wa-dropdown-item>").unwrap();
        Some(page[start..end].to_owned())
    };
    let page = get("/w/blog-site/devices").2;
    assert!(
        item(&page, "HDMI Output").unwrap().contains(">Off<"),
        "{page}"
    );
    assert!(
        !item(&page, "Built-in Audio").unwrap().contains(">Off<"),
        "{page}"
    );
    assert_eq!(
        post("/workspaces/blog-site/device", "item=built-in-audio&on=1").0,
        303
    );
    assert!(
        get("/w/blog-site/devices")
            .2
            .contains(r#"data-name="built-in-audio""#)
    );

    // The tab numbers its devices in the order agents use; a device added
    // goes last, and a drag saves the new order.
    let order = || {
        let page = get("/w/blog-site/devices").2;
        page.split(r#"data-name=""#)
            .skip(1)
            .map(|rest| rest[..rest.find('"').unwrap()].to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        post("/workspaces/blog-site/device", "item=hdmi-output&on=1").0,
        303
    );
    assert_eq!(order(), ["built-in-audio", "hdmi-output"]);
    let (status, head, _) = post(
        "/workspaces/blog-site/order",
        "devices=hdmi-output,built-in-audio",
    );
    assert_eq!(status, 303);
    assert_eq!(location(&head), "/w/blog-site/devices");
    assert_eq!(order(), ["hdmi-output", "built-in-audio"]);
    // ✕ takes a device out of the workspace and its order.
    assert_eq!(
        post("/workspaces/blog-site/device", "item=hdmi-output&on=0").0,
        303
    );
    assert_eq!(order(), ["built-in-audio"]);

    // Switching a group off takes its devices out of every workspace and
    // its order; they can't be added until it's on again. Browsers off,
    // there's no Connect device.
    assert_eq!(
        post("/devices/groups", "group=this-computer&action=off").0,
        303
    );
    let page = get("/w/blog-site/devices").2;
    assert!(order().is_empty(), "{page}");
    assert!(item(&page, "Built-in Audio").is_none(), "{page}");
    assert!(page.contains(r#"data-dialog-open="connect-device""#));
    assert_eq!(post("/devices/groups", "group=browsers&action=off").0, 303);
    let page = get("/w/blog-site/devices").2;
    assert!(!page.contains("connect-device"), "{page}");
    assert!(!page.contains("Add device"), "nothing to add: {page}");
}

/// Read a stream until `needle` shows up.
fn stream_shows(stream: &mut TcpStream, needle: &str) -> bool {
    let deadline = std::time::Instant::now() + WAIT;
    let mut received = String::new();
    let mut buffer = [0_u8; 4096];
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    while std::time::Instant::now() < deadline {
        match stream.read(&mut buffer) {
            Ok(0) => return false,
            Ok(read) => {
                received.push_str(&String::from_utf8_lossy(&buffer[..read]));
                if received.contains(needle) {
                    return true;
                }
            }
            Err(_) => {}
        }
    }
    false
}

/// Speech control and volume are per workspace: its agents
/// see and may call only what it allows, at volumes in its range, and a
/// connected agent is told when that changes.
#[test]
fn a_workspace_controls_what_its_agents_play() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("speech.toml");
    std::fs::write(
        &config,
        INERT_PROFILE.replace("arbitrary_text = false", "arbitrary_text = true"),
    )
    .unwrap();
    let created = agent_speak(&["token", "create", "ci"], &data, None);
    let bearer = format!(
        "Bearer {}",
        String::from_utf8(created.stdout).unwrap().trim()
    );
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let post = |path: &str, body: &str| {
        exchange(
            port,
            "POST",
            path,
            &[
                ("Cookie", session.as_str()),
                ("Origin", origin.as_str()),
                ("Content-Type", "application/x-www-form-urlencoded"),
            ],
            body,
        )
    };
    let list = r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#;
    let speak = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"speak_text","arguments":{"text":"hello there","device":"none"}}}"#;

    // A connected agent's own stream, to hear about changes.
    let initialize = exchange(
        port,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("Authorization", bearer.as_str()),
        ],
        INITIALIZE,
    );
    let id = initialize
        .1
        .lines()
        .find_map(|line| line.strip_prefix("mcp-session-id: "))
        .expect("a session")
        .trim()
        .to_owned();
    exchange(
        port,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("Authorization", bearer.as_str()),
            ("Mcp-Session-Id", id.as_str()),
        ],
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\nAuthorization: {bearer}\r\nMcp-Session-Id: {id}\r\n\r\n"
    )
    .unwrap();

    let agent = mcp_session(port, "/mcp", Some(&bearer));
    assert!(agent(list).1.contains(r#""name":"speak_text""#));

    // Speech control › Allow any text, off: gone from the list, refused.
    assert_eq!(post("/workspaces/default/policy", "allow_text=0").0, 303);
    assert!(
        stream_shows(&mut stream, "notifications/tools/list_changed"),
        "the connected agent is told"
    );
    let (_, body) = agent(list);
    assert!(!body.contains(r#""name":"speak_text""#), "{body}");
    let (_, body) = agent(speak);
    assert!(body.contains("doesn't allow speaking any text"), "{body}");

    // Longest text, and the volume range: what agents are told, and a
    // default outside the range follows it.
    assert_eq!(
        post(
            "/workspaces/default/policy",
            "allow_text=1&maximum_characters=5"
        )
        .0,
        303
    );
    assert_eq!(
        post(
            "/workspaces/default/policy",
            "minimum_volume=10&maximum_volume=30"
        )
        .0,
        303
    );
    let (_, body) = agent(&capabilities_call(None));
    assert!(body.contains(r#"\"maximum_characters\":5"#), "{body}");
    assert!(body.contains(r#"\"maximum_gain\":0.3"#), "{body}");
    assert!(body.contains(r#"\"default_gain\":0.3"#), "{body}");
    let (_, body) = agent(speak);
    assert!(body.contains("no more than 5 characters"), "{body}");
    let loud = r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"speak_text","arguments":{"text":"hi","gain":0.5,"device":"none"}}}"#;
    let (_, body) = agent(loud);
    assert!(
        body.contains("gain must be between 0.10 and 0.30"),
        "{body}"
    );

    // Limit text length, off: the workspace sets no limit; agents are told
    // only what the engine accepts (here the profile's own, 1 character).
    assert_eq!(post("/workspaces/default/policy", "limit_text=0").0, 303);
    let (_, body) = agent(&capabilities_call(None));
    assert!(body.contains(r#"\"maximum_characters\":1}"#), "{body}");

    // A lowest volume above the highest is refused.
    assert_eq!(
        post(
            "/workspaces/default/policy",
            "minimum_volume=60&maximum_volume=20"
        )
        .0,
        422
    );
    drop(server);
}

fn test_wav(seconds: u32) -> Vec<u8> {
    let rate = 8000_u32;
    let samples = rate * seconds;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    for field in [
        16_u32.to_le_bytes().to_vec(),
        1_u16.to_le_bytes().to_vec(),
        1_u16.to_le_bytes().to_vec(),
        rate.to_le_bytes().to_vec(),
        (rate * 2).to_le_bytes().to_vec(),
        2_u16.to_le_bytes().to_vec(),
        16_u16.to_le_bytes().to_vec(),
    ] {
        bytes.extend_from_slice(&field);
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(samples * 2).to_le_bytes());
    bytes.resize(bytes.len() + (samples * 2) as usize, 0);
    bytes
}

/// Soundboards: the user's own, built on Sounds from
/// phrases and uploads; a workspace's agents play from the boards it
/// allows, by item ID, and from nothing else.
#[test]
fn soundboards_are_built_on_sounds_and_played_by_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let created = agent_speak(&["token", "create", "ci"], &data, None);
    let bearer = format!(
        "Bearer {}",
        String::from_utf8(created.stdout).unwrap().trim()
    );
    let mut server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let form = |path: &str, body: &str| {
        exchange(
            port,
            "POST",
            path,
            &[
                ("Cookie", session.as_str()),
                ("Origin", origin.as_str()),
                ("Content-Type", "application/x-www-form-urlencoded"),
            ],
            body,
        )
    };
    let upload = |path: &str, name: &str, body: &[u8]| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {session}\r\nOrigin: {origin}\r\nContent-Type: audio/wav\r\nX-File-Name: {name}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(body).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    };

    assert_eq!(form("/sounds", "name=Build+alerts").0, 303);
    assert_eq!(
        form(
            "/sounds/build-alerts/phrase",
            "name=Build+finished&text=Build+finished."
        )
        .0,
        303
    );
    // An upload is checked; a refusal says why and keeps nothing. A new
    // sound is last, so the board opens on its last page.
    let answer = upload("/sounds/build-alerts/upload", "chime.wav", &test_wav(1));
    assert!(
        answer.contains("location: /sounds?open=build-alerts&page=last\r\n"),
        "{answer}"
    );
    let answer = upload("/sounds/build-alerts/upload", "notes.txt", b"not audio");
    assert!(answer.contains("error=format"), "{answer}");
    let audio = data.join("audio");
    let files = || std::fs::read_dir(&audio).unwrap().count();
    assert_eq!(files(), 1, "only the chime is kept");
    let page = exchange(
        port,
        "GET",
        "/sounds?open=build-alerts",
        &[("Cookie", session.as_str())],
        "",
    )
    .2;
    assert!(
        page.contains("build-finished") && page.contains("Sound · 0:01"),
        "{page}"
    );
    // Play is for this page: a sound comes back as its own file, to play
    // here; a phrase needs a voice, and this workspace has none.
    let (status, head, body) = exchange(
        port,
        "GET",
        "/sounds/build-alerts/items/chime/audio",
        &[("Cookie", session.as_str())],
        "",
    );
    assert_eq!(status, 200, "{head}");
    assert!(head.contains("content-type: audio/wav"), "{head}");
    assert!(body.starts_with("RIFF"), "the stored file");
    let (status, _, body) = exchange(
        port,
        "GET",
        "/sounds/build-alerts/items/build-finished/audio",
        &[("Cookie", session.as_str())],
        "",
    );
    assert_eq!(status, 422);
    assert_eq!(body, "The default workspace has no voice.");
    // Delete board asks first; the pop-up says how many items go with it.
    let page = exchange(
        port,
        "GET",
        "/sounds?open=build-alerts&delete=build-alerts",
        &[("Cookie", session.as_str())],
        "",
    )
    .2;
    assert!(
        page.contains("Delete Build alerts?") && page.contains("items are deleted too"),
        "{page}"
    );
    // Several files at once: the page names those not added, grouped by
    // why each wasn't.
    let page = exchange(
        port,
        "GET",
        "/sounds?open=build-alerts&skipped=notes.txt:format,click.wav:length,cover.jpg:format",
        &[("Cookie", session.as_str())],
        "",
    )
    .2;
    assert!(
        page.contains(
            "Not added: notes.txt, cover.jpg (not WAV, MP3, FLAC or Ogg); \
             click.wav (length can&#39;t be read: may be damaged)."
        ),
        "{page}"
    );

    // Made on a workspace's Sounds tab, a board is in that workspace: its
    // agents may play its items.
    let agent = mcp_session(port, "/mcp", Some(&bearer));
    let list = r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#;
    let cues = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_audio_cues","arguments":{}}}"#;
    assert!(agent(list).1.contains("play_audio_cue"));
    let (_, body) = agent(cues);
    assert!(body.contains(r#"\"id\":\"build-finished\""#), "{body}");
    assert!(body.contains(r#"\"id\":\"chime\""#), "{body}");
    let play = |id: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"play_audio_cue","arguments":{{"cue_id":"{id}","device":"none"}}}}}}"#
        )
    };
    assert!(agent(&play("tests-failed")).1.contains("unknown_audio_cue"));
    // A workspace plays only the boards in it: with none, agents get no
    // soundboard tool and no item plays. The board stays, to add again.
    let (status, head, _) = form("/workspaces/default/policy", "board=build-alerts&on=0");
    assert_eq!(status, 303);
    assert!(head.contains("location: /sounds\r\n"), "{head}");
    assert!(!agent(list).1.contains("play_audio_cue"));
    assert!(agent(&play("chime")).1.contains("unknown_audio_cue"));
    let page = exchange(port, "GET", "/sounds", &[("Cookie", session.as_str())], "").2;
    assert!(
        page.contains(r#"value="build-alerts" data-post="/workspaces/default/policy" data-field="board">Build alerts<"#),
        "under Add soundboard: {page}"
    );

    // Removing an item deletes its sound; the folder stays private, so the
    // server still starts.
    assert_eq!(form("/sounds/build-alerts/items/chime/remove", "").0, 303);
    assert_eq!(files(), 0);
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    drop(server);
    let server = start(&data, &config);
    drop(server);
}

/// One store: `config set` and `edit` write through the
/// store, and a running server applies them without a restart.
/// `edit` behaves as `crontab -e`: an invalid edit reopens with the errors
/// as comments, and quitting then changes nothing.
#[cfg(unix)]
#[test]
fn the_cli_edits_the_store_and_the_running_server_applies_it() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let server = start(&data, &config);
    let port = server.port;
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let settings_page = || {
        exchange(
            port,
            "GET",
            "/settings",
            &[("Cookie", session.as_str())],
            "",
        )
        .2
    };
    assert!(settings_page().contains("Sounds of any length"));

    let set = agent_speak(
        &["config", "set", "server.longest_sound_seconds", "45"],
        &data,
        None,
    );
    assert!(set.status.success(), "{set:?}");
    let deadline = std::time::Instant::now() + WAIT;
    while !settings_page().contains("Sounds up to 45 s") {
        assert!(
            std::time::Instant::now() < deadline,
            "the server didn't apply it"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let refused = agent_speak(
        &["config", "set", "server.upload_megabytes", "0"],
        &data,
        None,
    );
    assert!(!refused.status.success());

    // The editor: first a bad edit, then quitting as reopened.
    let calls = directory.path().join("calls");
    let editor = directory.path().join("editor.sh");
    std::fs::write(
        &editor,
        format!(
            "#!/bin/sh\nn=$(cat {calls} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {calls}\ncp \"$1\" {log}.$n\nif [ $n = 1 ]; then sed -i.bak 's/allow_any_text = true/allow_any_text = maybe/' \"$1\"; fi\nif [ $n = 3 ]; then sed -i.bak 's/allow_any_text = true/allow_any_text = false/' \"$1\"; fi\n",
            calls = calls.display(),
            log = directory.path().join("seen").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o700)).unwrap();
    let edit = || {
        Command::new(env!("CARGO_BIN_EXE_agent-speak"))
            .args(["edit", "workspace", "default", "--data-dir"])
            .arg(&data)
            .env("EDITOR", &editor)
            .env_remove("VISUAL")
            .output()
            .unwrap()
    };
    let quit = edit();
    assert_eq!(String::from_utf8_lossy(&quit.stdout), "no changes\n");
    let reopened = std::fs::read_to_string(directory.path().join("seen.2")).unwrap();
    assert!(reopened.starts_with("# error: "), "{reopened}");
    assert!(
        reopened.contains("allow_any_text = maybe"),
        "the edit is kept"
    );
    let saved = edit();
    assert_eq!(
        String::from_utf8_lossy(&saved.stdout),
        "saved workspace `default`\n"
    );
    let page = exchange(
        port,
        "GET",
        "/settings?open=speech-control",
        &[("Cookie", session.as_str())],
        "",
    )
    .2;
    assert!(
        page.contains(r#"name="allow_text" value="0""#),
        "Allow any text is off: {page}"
    );
    drop(server);
}

/// An agent without a key is told it needs one:
/// on `/mcp`, and on the OAuth addresses MCP clients try next, which
/// earlier answered "cross-origin requests are not allowed".
#[test]
fn an_agent_without_a_key_is_told_it_needs_one() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let server = start(&data, &config);
    let port = server.port;
    // Agents without a token are refused on the default workspace.
    assert_eq!(
        agent_speak(&["guest", "disable"], &data, None)
            .status
            .code(),
        Some(0)
    );
    let json = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    let (status, _, body) = exchange(port, "POST", "/mcp", &json, INITIALIZE);
    assert_eq!(status, 401);
    assert!(body.contains("needs an agent key"), "{body}");
    for path in [
        "/register",
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let method = if path == "/register" { "POST" } else { "GET" };
        let (status, _, body) = exchange(port, method, path, &json, "{}");
        assert_eq!(status, 404, "{path}");
        assert!(body.contains("needs an agent key"), "{path}: {body}");
    }
    drop(server);
}

/// When the speech engine the profile names isn't there, an agent asking
/// to speak is told how the user can set one up, not that "the backend"
/// failed.
#[test]
fn an_agent_is_told_when_no_speech_engine_is_set_up() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("missing-engine.toml");
    // Git may check the fixture out with CRLF line endings (Windows).
    let profile = INERT_PROFILE
        .replace("\r\n", "\n")
        .replace("arbitrary_text = false", "arbitrary_text = true")
        .replace("[tts]\nenabled = false", "[tts]\nenabled = true")
        .replace(
            "provider = \"system\"",
            "provider = \"utterpipe-missing-engine\"",
        )
        .replace("maximum_characters = 1", "maximum_characters = 100")
        .replace("[tts.provider_options]\nvoice_id = \"\"\n", "");
    std::fs::write(&config, profile).unwrap();
    let server = start(&data, &config);
    let agent = mcp_session(server.port, "/mcp", None);
    let (_, body) = agent(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"speak_text","arguments":{"text":"hello","device":"none"}}}"#,
    );
    assert!(
        body.contains("no speech engine is set up yet") && body.contains("Settings › Engines"),
        "{body}"
    );
    drop(server);
}

/// A workspace whose voice can't speak says so: the setup guide and
/// Activity list it with a way to the Voice setting, and the Voice card's
/// summary says it can't speak while the picker still shows the choice
/// (here the OS default, with speech off in the profile). A workspace made
/// from it starts with its voice, so it says the same.
#[test]
fn a_workspace_that_cant_speak_says_so() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");
    let config = directory.path().join("inert.toml");
    std::fs::write(&config, INERT_PROFILE).unwrap();
    let server = start(&data, &config);
    let port = server.port;
    let origin = format!("http://127.0.0.1:{port}");
    let (_, head, _) = exchange(port, "GET", "/", &[], "");
    let session = cookie_from(&head).unwrap();
    let get = |path: &str| exchange(port, "GET", path, &[("Cookie", session.as_str())], "").2;

    let (status, head, _) = exchange(
        port,
        "POST",
        "/workspaces",
        &[
            ("Cookie", session.as_str()),
            ("Origin", origin.as_str()),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        "name=Studio&slug=studio&from=",
    );
    assert_eq!(status, 303, "{head}");
    for base in ["", "/w/studio"] {
        // The setup guide, where a new workspace starts, says it too.
        let guide = get(&format!("{base}/activity"));
        assert!(
            guide.contains("Let&#39;s get your agents talking")
                && guide.contains("Agents can&#39;t speak in this workspace"),
            "{base}: {guide}"
        );
        let activity = get(&format!("{base}/fragments/activity"));
        assert!(
            activity.contains("Agents can&#39;t speak in this workspace")
                && activity.contains(&format!("{base}/settings?open=voice#voice")),
            "{base}: {activity}"
        );
        let settings = get(&format!("{base}/settings"));
        assert!(
            settings.contains("OS default · Can&#39;t speak")
                && settings.contains("OS default can&#39;t speak. Choose an engine.")
                && settings.contains(r#"<wa-option value="profile">"#),
            "{base}: {settings}"
        );
    }
    drop(server);
}
