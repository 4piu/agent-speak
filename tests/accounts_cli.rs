//! The account and token commands, run as a user would run them.

use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn agent_speak(data: &std::path::Path, args: &[&str], stdin: Option<&str>) -> Output {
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

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_owner_exists_from_first_use_then_tokens_are_shown_once_listed_and_revoked() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("server");

    let none = agent_speak(&data, &["token", "list"], None);
    assert!(none.status.success(), "{}", text(&none.stderr));
    assert!(text(&none.stdout).contains("no agent tokens"));
    let users = text(&agent_speak(&data, &["user", "list"], None).stdout);
    assert_eq!(users, "admin\tno password\n");
    assert!(text(&agent_speak(&data, &["guest", "status"], None).stdout).contains("accepted"));

    let short = agent_speak(&data, &["user", "password", "--stdin"], Some("short\n"));
    assert!(!short.status.success());
    let set = agent_speak(&data, &["user", "password", "--stdin"], Some("eight888\n"));
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert!(text(&agent_speak(&data, &["user", "list"], None).stdout).contains("password set"));
    assert!(
        agent_speak(&data, &["user", "password", "--clear"], None)
            .status
            .success()
    );
    assert!(text(&agent_speak(&data, &["user", "list"], None).stdout).contains("no password"));
    assert!(
        !agent_speak(&data, &["user", "password", "nobody", "--clear"], None)
            .status
            .success()
    );

    assert!(text(&agent_speak(&data, &["guest", "disable"], None).stdout).contains("refused"));
    assert!(text(&agent_speak(&data, &["guest", "status"], None).stdout).contains("refused"));
    assert!(text(&agent_speak(&data, &["guest", "enable"], None).stdout).contains("accepted"));

    let token = agent_speak(&data, &["token", "create", "laptop-claude"], None);
    assert!(token.status.success(), "{}", text(&token.stderr));
    let secret = text(&token.stdout).trim().to_owned();
    assert!(secret.starts_with("ask_agent_"));
    assert!(text(&token.stderr).contains("shown once"));

    let list = agent_speak(&data, &["token", "list"], None);
    let listed = text(&list.stdout);
    assert!(listed.contains("laptop-claude"));
    assert!(!listed.contains(&secret), "the secret is never listed");

    let database = std::fs::read(data.join("agent-speak.db")).unwrap();
    assert!(
        !database
            .windows(secret.len())
            .any(|window| window == secret.as_bytes()),
        "only the hash is stored"
    );

    assert!(
        agent_speak(&data, &["token", "revoke", "laptop-claude"], None)
            .status
            .success()
    );
    assert!(text(&agent_speak(&data, &["token", "list"], None).stdout).contains("no agent tokens"));
}
