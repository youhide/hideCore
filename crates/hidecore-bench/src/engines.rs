//! The engines we compare, and how to drive each one.

use std::process::{Command, Output};

use clap::ValueEnum;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum EngineName {
    Orbstack,
    DockerDesktop,
    Colima,
    Podman,
}

pub struct Engine {
    pub name: EngineName,
    /// How the `docker` CLI reaches it.
    endpoint: Endpoint,
    start: &'static [&'static str],
    stop: &'static [&'static str],
    version: &'static [&'static str],
    /// Substrings of the executable paths of the engine's own processes.
    /// The VM process of Virtualization.framework is counted for every engine,
    /// since only one runs at a time.
    pub process_markers: &'static [&'static str],
}

enum Endpoint {
    Context(&'static str),
    /// Podman's Docker-compatible socket, found with `podman machine inspect`.
    PodmanSocket,
}

/// The process that holds a Virtualization.framework VM's memory.
pub const VZ_PROCESS: &str = "com.apple.Virtualization.VirtualMachine";

impl Engine {
    pub fn get(name: EngineName) -> Self {
        match name {
            EngineName::Orbstack => Self {
                name,
                endpoint: Endpoint::Context("orbstack"),
                start: &["orb", "start"],
                stop: &["orb", "stop"],
                version: &["orb", "version"],
                process_markers: &["/OrbStack.app/", "/.orbstack/"],
            },
            EngineName::DockerDesktop => Self {
                name,
                endpoint: Endpoint::Context("desktop-linux"),
                start: &["docker", "desktop", "start"],
                stop: &["docker", "desktop", "stop"],
                version: &["docker", "desktop", "version"],
                process_markers: &["/Docker.app/", "com.docker."],
            },
            EngineName::Colima => Self {
                name,
                endpoint: Endpoint::Context("colima"),
                start: &["colima", "start"],
                stop: &["colima", "stop"],
                version: &["colima", "version"],
                process_markers: &["/colima", "/limactl", "/lima/"],
            },
            EngineName::Podman => Self {
                name,
                endpoint: Endpoint::PodmanSocket,
                start: &["podman", "machine", "start"],
                stop: &["podman", "machine", "stop"],
                version: &["podman", "version", "--format", "{{.Client.Version}}"],
                process_markers: &["/podman", "/vfkit", "/krunkit", "/gvproxy"],
            },
        }
    }

    pub fn label(&self) -> &'static str {
        match self.name {
            EngineName::Orbstack => "orbstack",
            EngineName::DockerDesktop => "docker-desktop",
            EngineName::Colima => "colima",
            EngineName::Podman => "podman",
        }
    }

    pub fn start(&self) -> std::io::Result<Output> {
        run(self.start)
    }

    pub fn stop(&self) -> std::io::Result<Output> {
        run(self.stop)
    }

    /// The engine's own version, as its tool prints it.
    pub fn version(&self) -> String {
        run(self.version)
            .ok()
            .filter(|output| output.status.success())
            .map(|output| {
                first_line(&output.stdout)
                    .trim_start_matches("Version:")
                    .trim()
                    .to_owned()
            })
            .unwrap_or_default()
    }

    /// A `docker` command aimed at this engine.
    pub fn docker(&self, args: &[&str]) -> Command {
        let mut command = Command::new("docker");
        match &self.endpoint {
            Endpoint::Context(context) => {
                command.args(["--context", context]);
            }
            Endpoint::PodmanSocket => {
                if let Some(socket) = podman_socket() {
                    command.env("DOCKER_HOST", format!("unix://{socket}"));
                }
            }
        }
        command.args(args);
        command
    }

    /// Whether the Docker API answers.
    pub fn is_up(&self) -> bool {
        self.docker(&["info", "--format", "{{.ServerVersion}}"])
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// The Docker Engine version behind it.
    pub fn server_version(&self) -> String {
        self.docker(&["version", "--format", "{{.Server.Version}}"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| first_line(&output.stdout))
            .unwrap_or_default()
    }
}

fn run(argv: &[&str]) -> std::io::Result<Output> {
    Command::new(argv[0]).args(&argv[1..]).output()
}

fn first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn podman_socket() -> Option<String> {
    let output = Command::new("podman")
        .args([
            "machine",
            "inspect",
            "--format",
            "{{.ConnectionInfo.PodmanSocket.Path}}",
        ])
        .output()
        .ok()?;
    let path = first_line(&output.stdout);
    (output.status.success() && !path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_engine_is_described() {
        for name in EngineName::value_variants() {
            let engine = Engine::get(*name);
            assert_eq!(engine.name, *name);
            assert!(!engine.process_markers.is_empty());
            assert_eq!(name.to_possible_value().unwrap().get_name(), engine.label());
        }
    }

    #[test]
    fn first_line_skips_blanks() {
        assert_eq!(first_line(b"\n  2.2.5 \nmore"), "2.2.5");
        assert_eq!(first_line(b""), "");
    }
}
