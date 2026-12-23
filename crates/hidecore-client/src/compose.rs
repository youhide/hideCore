//! Compose projects, by Docker's own `docker compose`: it alone reads a Compose file as
//! the user's terminal does.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::command_line;
use crate::docker::Engine;
use crate::live::Snapshot;
use crate::model::{Container, Project, Volume};
use crate::work::{Part, Worker};

/// The names Compose looks for in a folder, in its order.
const NAMES: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yml",
    "docker-compose.yaml",
];

/// What to run Compose with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compose {
    /// Where it runs, as `docker compose` in a terminal there does.
    folder: PathBuf,
    /// Those it does not find there by itself.
    files: Vec<PathBuf>,
    /// The files with variables, but for `.env`.
    variables: Vec<PathBuf>,
    /// Empty, Compose chooses it.
    name: String,
    /// Whether the folder is what the project's paths start at, whatever its files are.
    is_known: bool,
}

/// What a Compose file says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The project's name.
    pub name: String,
    pub services: Vec<String>,
}

impl Compose {
    /// A Compose file, or the folder with one, as the user names it. `~` is the home
    /// folder.
    pub fn at(path: &str, name: &str) -> Result<Self, String> {
        let path = path.trim();
        if path.is_empty() {
            return Err("It needs a Compose file, or the folder with one".to_owned());
        }
        let path = match (path.strip_prefix('~'), std::env::home_dir()) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
                home.join(rest.trim_start_matches(['/', '\\']))
            }
            _ => PathBuf::from(path),
        };
        if !path.is_absolute() {
            return Err(format!("{} is not a whole path", path.display()));
        }
        let compose = |folder: &Path, files| Self {
            folder: folder.to_owned(),
            files,
            name: name.trim().to_owned(),
            ..Self::default()
        };
        if path.is_dir() {
            if !NAMES.iter().any(|name| path.join(name).is_file()) {
                let folder = path.display();
                return Err(format!("There is no {} in {folder}", NAMES[0]));
            }
            return Ok(compose(&path, Vec::new()));
        }
        let (true, Some(folder)) = (path.is_file(), path.parent()) else {
            return Err(format!("{} is not there", path.display()));
        };
        // Found by itself, it comes with its `compose.override.yaml`.
        let first = NAMES.iter().find(|name| folder.join(name).is_file());
        if first.is_some_and(|first| path.file_name() == Some(first.as_ref())) {
            return Ok(compose(folder, Vec::new()));
        }
        Ok(compose(folder, vec![path.clone()]))
    }

    /// As a project was started. The error is why it cannot be again.
    pub fn of(project: &Project) -> Result<Self, &'static str> {
        let Some(folder) = &project.folder else {
            return Err("its folder is unknown");
        };
        let files: Vec<_> = project.files.iter().map(PathBuf::from).collect();
        if files.is_empty() {
            return Err("its Compose file is unknown");
        }
        if !files.iter().all(|file| file.is_file()) {
            return Err("its Compose file is gone");
        }
        Ok(Self {
            folder: folder.into(),
            files,
            variables: project.variables.iter().map(PathBuf::from).collect(),
            name: project.name.clone(),
            is_known: true,
        })
    }

    fn command(&self, socket: &Path) -> Command {
        let mut command = command_line::docker(socket);
        command.arg("compose").args(["--ansi", "never"]);
        command.args(["--progress", "plain"]);
        if !self.name.is_empty() {
            command.arg("--project-name").arg(&self.name);
        }
        if self.is_known {
            command.arg("--project-directory").arg(&self.folder);
        }
        for file in &self.files {
            command.arg("--file").arg(file);
        }
        for file in &self.variables {
            command.arg("--env-file").arg(file);
        }
        if self.folder.is_dir() {
            command.current_dir(&self.folder);
        }
        command
    }

    /// Reads the file, and changes nothing. What is wrong with it is the error.
    pub fn look(&self, socket: &Path) -> io::Result<Found> {
        let output = self
            .command(socket)
            .args(["config", "--format", "json"])
            .stdin(Stdio::null())
            .output()
            .map_err(missing)?;
        if !output.status.success() {
            return Err(io::Error::other(refused(&output.stderr)));
        }
        // It has the values of all variables, which are nobody's business.
        let read = serde_json::from_slice::<Value>(&output.stdout);
        let read = read.map_err(|_| io::Error::other("Compose's answer could not be read"))?;
        let services = read["services"].as_object().into_iter().flatten();
        Ok(Found {
            name: crate::docker::text(&read["name"]),
            services: services.map(|(name, _)| name.clone()).collect(),
        })
    }

    /// Makes and starts what does not run, and makes again what the file has otherwise by
    /// now. With `build`, the images it builds are built again first.
    pub fn up(&self, socket: &Path, build: bool, worker: &Worker) -> io::Result<()> {
        worker.step("Starting");
        let mut command = self.command(socket);
        command.args(["up", "--detach"]);
        if build {
            command.arg("--build");
        }
        worker.run(&mut command).map_err(missing)
    }

    /// Pulls the images it does not build.
    pub fn pull(&self, socket: &Path, worker: &Worker) -> io::Result<()> {
        worker.step("Pulling the images");
        let mut command = self.command(socket);
        command.args(["pull", "--ignore-buildable"]);
        worker.run(&mut command).map_err(missing)
    }
}

fn missing(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::NotFound => io::Error::other("the docker command was not found"),
        _ if is_dockers_own(&error.to_string()) => io::Error::other(NO_COMPOSE),
        _ => error,
    }
}

const NO_COMPOSE: &str =
    "Docker has no Compose here. hideCore adds its own as it starts, so start it again";

/// Whether these last words are Docker's and not Compose's: without the plugin it takes the
/// flags for its own, or knows no such command.
fn is_dockers_own(last: &str) -> bool {
    last.contains("'docker --help'")
}

/// Why Compose refused a file: its last line, without what it quotes of a file with
/// variables, where the rest of the file may be in it.
fn refused(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    let mut lines = said.lines().rev().map(str::trim);
    let last = lines.find(|line| !line.is_empty()).unwrap_or_default();
    let last = last.split(" near ").next().unwrap_or_default();
    if last.is_empty() {
        return "Compose did not say why".to_owned();
    }
    if is_dockers_own(last) {
        return NO_COMPOSE.to_owned();
    }
    last.to_owned()
}

/// The volumes that go with a project when all of it does: those Compose made for it, and
/// those without a name that its containers have. Never one that another container has.
pub fn volumes(project: &Project, snapshot: &Snapshot) -> Vec<String> {
    let has = |one: &Container, volume: &Volume| one.volumes.contains(&volume.name);
    let is_own = |one: &&Container| project.containers.iter().any(|own| own.id == one.id);
    let (own, others): (Vec<_>, Vec<_>) = snapshot.containers.iter().partition(is_own);
    let volumes = snapshot.volumes.iter().filter(|volume| {
        let is_its = volume.project() == Some(&project.name)
            || (volume.is_anonymous() && own.iter().any(|one| has(one, volume)));
        is_its && !others.iter().any(|one| has(one, volume))
    });
    volumes.map(|volume| volume.name.clone()).collect()
}

/// Takes a project away, as `docker compose down` does, and then these of its volumes.
pub fn delete(
    engine: &Engine,
    socket: &Path,
    name: &str,
    volumes: &[String],
    worker: &Worker,
) -> io::Result<()> {
    worker.step("Deleting the containers and networks");
    let mut command = command_line::docker(socket);
    command.args(["compose", "--ansi", "never", "--progress", "plain"]);
    // By its name alone Docker knows what is of it, also without its file.
    command.args(["--project-name", name, "down", "--remove-orphans"]);
    // Not where the file of another may be found: Compose looks in the folders above too.
    command.current_dir(command_line::bare_folder());
    worker.run(&mut command).map_err(missing)?;
    worker.step("Deleting the volumes");
    let total = volumes.len() as u64;
    for (done, volume) in volumes.iter().enumerate() {
        if worker.is_stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        worker.part(Part::Items {
            done: done as u64,
            total,
        });
        match engine.delete(&format!("/volumes/{volume}"), &[]) {
            Ok(()) => worker.say(format!("Volume {volume} deleted")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io::Error::other(format!("the volume {volume}: {error}")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[test]
    fn a_folder_or_its_file_is_the_same() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name).display().to_string();
        assert!(Compose::at(&path(""), "").is_err(), "there is none yet");
        fs::write(path("compose.yaml"), "").unwrap();
        fs::write(path("other.yaml"), "").unwrap();
        let whole = Compose::at(&path(""), " shop ").unwrap();
        assert_eq!((whole.files.len(), &*whole.name), (0, "shop"));
        assert_eq!(Compose::at(&path("compose.yaml"), "shop").unwrap(), whole);
        let other = Compose::at(&path("other.yaml"), "").unwrap();
        assert_eq!(other.files, [folder.path().join("other.yaml")]);
        // Compose would take the first one by itself.
        fs::write(path("docker-compose.yml"), "").unwrap();
        let second = Compose::at(&path("docker-compose.yml"), "").unwrap();
        assert_eq!(second.files.len(), 1);
        for wrong in ["", "  ", "compose.yaml", &path("missing.yaml")] {
            assert!(Compose::at(wrong, "").is_err(), "{wrong}");
        }
    }

    #[test]
    fn what_a_file_with_variables_has_is_not_told() {
        let said = b"time=1 level=warning\nfailed to read /a/.env: line 2: unexpected character \
                     \"/\" in variable name near \"PASS/WORD=hunter2\"\n\n";
        let told = refused(said);
        assert!(told.ends_with("in variable name"), "{told}");
        assert_eq!(refused(b"\n"), "Compose did not say why");
    }

    #[test]
    fn a_docker_without_compose_is_known_by_its_last_words() {
        let usage = "Usage:  docker [OPTIONS] COMMAND [ARG...]";
        for said in [
            format!(
                "unknown flag: --ansi\n\n{usage}\n\nRun 'docker --help' for more information\n"
            ),
            "docker: unknown command: docker compose\n\nRun 'docker --help' for more information"
                .to_owned(),
            "docker: 'compose' is not a docker command.\nSee 'docker --help'\n".to_owned(),
        ] {
            assert_eq!(refused(said.as_bytes()), NO_COMPOSE);
            // A job has only the last line.
            let last = io::Error::other(said.trim().lines().last().unwrap().to_owned());
            assert_eq!(missing(last).to_string(), NO_COMPOSE);
        }
        let own = b"unknown flag: --x\n\nRun 'docker compose up --help' for more information";
        assert_ne!(refused(own), NO_COMPOSE);
    }

    #[test]
    fn only_its_own_volumes_go_with_a_project() {
        let container = |name: &str, project: &str, volumes: &[&str]| {
            let mounts = volumes
                .iter()
                .map(|name| json!({ "Type": "volume", "Name": name }));
            Container::read(&json!({
                "Id": name, "Names": [format!("/{name}")], "State": "running",
                "Labels": { "com.docker.compose.project": project },
                "Mounts": mounts.collect::<Vec<_>>(),
            }))
        };
        let volume = |name: &str, label: &str, value: &str| {
            Volume::read(&json!({ "Name": name, "Labels": { label: value } }))
        };
        let project = "com.docker.compose.project";
        let anonymous = "com.docker.volume.anonymous";
        let snapshot = Snapshot {
            containers: Arc::new(vec![
                container("web", "shop", &["shop_db", "0a", "mine"]),
                container("other", "blog", &["0b", "shop_shared"]),
            ]),
            volumes: Arc::new(vec![
                volume("0a", anonymous, ""),
                volume("0b", anonymous, ""),
                volume("blog_db", project, "blog"),
                volume("mine", "x", "y"),
                volume("shop_db", project, "shop"),
                volume("shop_old", project, "shop"),
                volume("shop_shared", project, "shop"),
            ]),
            ..Snapshot::default()
        };
        let projects = Project::all(&snapshot.containers);
        let shop = projects.iter().find(|one| one.name == "shop").unwrap();
        assert_eq!(volumes(shop, &snapshot), ["0a", "shop_db", "shop_old"]);
    }
}
