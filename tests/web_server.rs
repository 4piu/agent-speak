//! `serve --web`: request guards and agent tokens, checked over real sockets.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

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
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("listening on http://127.0.0.1:") {
                let port: u16 = rest.split('/').next().unwrap().parse().unwrap();
                let _ = sender.send(port);
            }
        }
    });
    let port = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("server did not report its address");
    Server { child, port }
}

/// One HTTP/1.1 request; returns the status code and the raw head.
fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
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
    let head = response
        .split("\r\n\r\n")
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    (status, head)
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

    // The Host rule.
    assert_eq!(
        request(port, "GET", "/login", &[("Host", "evil.example")], "").0,
        421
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
    assert!(head.contains("location: /login"));
    let (status, head) = request(port, "GET", "/static/app.css", &[], "");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/css"));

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

    let (status, head) = request(
        port,
        "POST",
        "/login",
        &form,
        "name=admin&password=a+long+enough+passphrase",
    );
    assert_eq!(status, 303, "{head}");
    assert!(
        head.contains("httponly") && head.contains("samesite=strict"),
        "{head}"
    );
    let cookie = cookie_from(&head).expect("a session cookie");
    assert!(cookie.starts_with("ask_session=ask_session_"));

    let (status, _) = request(port, "GET", "/", &[("Cookie", &cookie)], "");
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
        request(port, "GET", "/", &[("Cookie", &cookie)], "").0,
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
    let (status, _) = request(port, "GET", "/", &[("Cookie", &cookie)], "");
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
    let (status, head) = request(port, "GET", "/", &[("Cookie", &cookie)], "");
    assert_eq!(status, 303);
    assert!(head.contains("location: /login"));
    assert_eq!(request(port, "GET", "/login", &[], "").0, 200);
}
