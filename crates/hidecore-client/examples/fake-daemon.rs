//! hideCore's daemon without a VM, in front of a Docker engine on Linux: to
//! run the app there while hideCore has no Linux backend (M7).
//!
//! ```text
//! cargo run -p hidecore-client --features testing --example fake-daemon -- /var/run/docker.sock
//! ```
//!
//! It serves the current user's sockets, `~/.hidecore/run`. Type `running`,
//! `frozen`, `stopped`, `starting` or `stopping` to put the VM there.

#[cfg(target_os = "linux")]
fn main() {
    use std::io::BufRead;

    use hidecore_client::live::Sockets;
    use hidecore_client::testing::FakeDaemon;
    use hidecore_core::model::EngineState;
    use hidecore_core::paths::Paths;

    let docker = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/var/run/docker.sock".into());
    let paths = Paths::current().expect("a home folder");
    std::fs::create_dir_all(&paths.run_dir).expect("the folder for the sockets");
    let sockets = Sockets::of(&paths);
    for socket in [&sockets.control, &sockets.watch, &sockets.docker] {
        // Left by the last run.
        let _ = std::fs::remove_file(socket);
    }
    let daemon = FakeDaemon::serve(docker.as_ref(), sockets, EngineState::Running);
    for line in std::io::stdin().lock().lines() {
        let state = match line.expect("a line").trim() {
            "running" => EngineState::Running,
            "frozen" => EngineState::Frozen,
            "stopped" => EngineState::Stopped,
            "starting" => EngineState::Starting,
            "stopping" => EngineState::Stopping,
            other => {
                eprintln!("no such state: {other}");
                continue;
            }
        };
        daemon.set(state);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("only for Linux: elsewhere, run hideCore's own daemon");
}
