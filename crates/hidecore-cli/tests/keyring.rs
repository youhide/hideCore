//! `hidecore` as the program that keeps Docker's passwords, where there is no keyring.
#![cfg(target_os = "linux")]

use std::io::{ErrorKind, Write};
use std::process::{Command, Output, Stdio};

/// Called by the name that Docker calls it by, in a session that has nobody to ask.
fn ask(action: &str, input: &str) -> Output {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("docker-credential-secretservice");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_hidecore"), &program).unwrap();
    let mut asked = Command::new(program)
        .arg(action)
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = asked.stdin.take().unwrap();
    // `list` has no use for it, and may have ended by now.
    match stdin.write_all(input.as_bytes()) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
        written => written.unwrap(),
    }
    drop(stdin);
    asked.wait_with_output().unwrap()
}

fn said(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap().trim()
}

/// Docker goes on with these, and pulls what is public.
#[test]
fn without_a_keyring_there_are_no_passwords() {
    let got = ask("get", "registry.example.org\n");
    assert!(!got.status.success());
    assert_eq!(said(&got), "credentials not found in native keychain");
    assert!(got.stderr.is_empty());
    let list = ask("list", "unused");
    assert!(list.status.success());
    assert_eq!(said(&list), "{}");
    assert!(ask("erase", "registry.example.org").status.success());
}

#[test]
fn a_password_that_is_not_kept_is_told_of() {
    let login = r#"{"ServerURL":"registry.example.org","Username":"ana","Secret":"quiet"}"#;
    let stored = ask("store", login);
    assert!(!stored.status.success());
    assert!(said(&stored).starts_with("no keyring is open here"));
    assert!(!said(&stored).contains("quiet"));
}

#[test]
fn docker_is_answered_in_the_words_that_it_knows() {
    assert_eq!(said(&ask("get", " \n")), "no credentials server URL");
    let nobody = ask("store", r#"{"ServerURL":"example.org","Secret":"quiet"}"#);
    assert_eq!(said(&nobody), "no credentials username");
    assert!(said(&ask("version", "")).starts_with("docker-credential-secretservice "));
    assert!(!ask("else", "").status.success());
}
