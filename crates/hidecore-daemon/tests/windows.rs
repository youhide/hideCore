//! `hidecored.exe` itself on Windows, as far as it goes without its engine, and Docker's
//! own command line at a pipe of ours.
#![cfg(windows)]

use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use hidecore_client::control::Client;
use hidecore_core::model::EngineState;
use hidecore_core::paths::{Paths, docker_host};
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_platform::ipc::{BlockingStream, Listener};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const PATIENCE: Duration = Duration::from_secs(30);
/// Without a console, as after a login.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct Daemon(Child);

impl Daemon {
    /// With a guest that is there by name only. Nothing here may start the engine: it would
    /// be with the computer's own WSL.
    fn start(home: &Path) -> Self {
        for file in ["distribution.tar.gz", "base.tar.gz", "pasta"] {
            fs::write(home.join(file), "").expect("writes");
        }
        let daemon = Command::new(env!("CARGO_BIN_EXE_hidecored"))
            .arg("--guest")
            .arg(home)
            .env("USERPROFILE", home)
            .env("LOCALAPPDATA", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        Self(daemon.expect("starts"))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn it_answers_while_the_engine_is_stopped() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::for_home(home.path());
    let mut daemon = Daemon::start(home.path());
    let mut client = Client::wait(&paths.control_socket, PATIENCE).expect("answers");
    assert_eq!(client.version(), env!("CARGO_PKG_VERSION"));
    let status = client.ask(&ClientMessage::Status).unwrap();
    let ServerMessage::Status(status) = status else {
        panic!("{status:?}");
    };
    assert_eq!(status.state, EngineState::Stopped);

    // Who only watches reaches it, and is hung up on while the engine does not run.
    let mut docker = BlockingStream::connect(&paths.docker_watch_socket).unwrap();
    docker.write_all(b"GET /_ping HTTP/1.1\r\n\r\n").unwrap();
    assert_eq!(docker.read(&mut [0; 8]).unwrap(), 0);

    // A second one of the user's leaves the first alone.
    let second = Daemon::start(home.path()).0.wait().unwrap();
    assert!(!second.success());
    assert!(Client::is_current(&paths.control_socket));

    client.ask(&ClientMessage::Quit).unwrap();
    assert!(daemon.0.wait().unwrap().success());
    assert!(Client::connect(&paths.control_socket).unwrap().is_none());
    let log = fs::read_to_string(paths.data_dir.join("logs").join("hidecored.log")).unwrap();
    assert!(log.contains("ready: Docker on"), "{log}");
    assert!(log.contains("another hidecored is running"), "{log}");
    assert!(log.contains("stopping"), "{log}");
}

/// As much of an engine as `docker exec` asks for, whose one program says back what it is
/// given once that has ended.
async fn engine(mut listener: Listener) {
    loop {
        let client = listener.accept().await.unwrap();
        tokio::spawn(async move {
            let mut client = BufReader::new(client);
            loop {
                let mut request = String::new();
                if client.read_line(&mut request).await.unwrap() == 0 {
                    return;
                }
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    client.read_line(&mut line).await.unwrap();
                    let line = line.trim().to_ascii_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                client.read_exact(&mut body).await.unwrap();
                let path = request.split(' ').nth(1).unwrap().to_owned();
                if path.ends_with("/start") {
                    client
                        .write_all(
                            b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\
                              Content-Type: application/vnd.docker.raw-stream\r\n\r\n",
                        )
                        .await
                        .unwrap();
                    let mut input = Vec::new();
                    client.read_to_end(&mut input).await.unwrap();
                    let mut frame = vec![1, 0, 0, 0];
                    frame.extend((input.len() as u32).to_be_bytes());
                    frame.extend(input);
                    client.write_all(&frame).await.unwrap();
                    client.shutdown().await.unwrap();
                    return;
                }
                let (status, answer) = if path.ends_with("/_ping") {
                    ("200 OK", "OK")
                } else if path.contains("/exec/") {
                    ("200 OK", r#"{"ID":"e","Running":false,"ExitCode":0}"#)
                } else if path.ends_with("/exec") {
                    ("201 Created", r#"{"Id":"e"}"#)
                } else {
                    ("200 OK", r#"{"Id":"c","State":{"Running":true}}"#)
                };
                let answer = if request.starts_with("HEAD") {
                    ""
                } else {
                    answer
                };
                let answer = format!(
                    "HTTP/1.1 {status}\r\nApi-Version: 1.51\r\nOstype: linux\r\n\
                     Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}",
                    answer.len()
                );
                client.write_all(answer.as_bytes()).await.unwrap();
            }
        });
    }
}

/// `docker exec -i` ends its input and still waits for the output: what a pipe of bytes
/// cannot say.
#[tokio::test(flavor = "multi_thread")]
async fn dockers_own_command_line_ends_its_input() {
    if Command::new("docker").arg("--version").output().is_err() {
        // The runner has it, and a test that never runs says nothing.
        assert!(std::env::var_os("CI").is_none(), "no docker here");
        eprintln!("no docker here: not tried");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::for_home(home.path());
    tokio::spawn(engine(Listener::bind(&paths.docker_socket).unwrap()));
    // More than a pipe has room for, too.
    for len in [5, 300_000] {
        let input: Vec<u8> = (0..len).map(|i| b'a' + (i % 26) as u8).collect();
        let host = docker_host(&paths.docker_socket);
        let (config, given) = (home.path().join(".docker"), input.clone());
        let output = tokio::task::spawn_blocking(move || {
            let mut docker = Command::new("docker")
                .args(["--host", &host, "exec", "-i", "c", "cat"])
                .env("DOCKER_CONFIG", config)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = docker.stdin.take().unwrap();
            std::thread::spawn(move || stdin.write_all(&given));
            docker.wait_with_output().unwrap()
        });
        let output = tokio::time::timeout(PATIENCE, output)
            .await
            .expect("docker waits for ever: it could not say that its input ended")
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        assert!(output.stdout == input, "{errors}");
    }
}
