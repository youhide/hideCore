//! What the app says the first time it opens: how far hideCore's start is,
//! which engine Docker commands use, and what there is to bring from another.

use std::path::{Path, PathBuf};

use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;

use crate::live::Snapshot;
use crate::migrate::{self, Source};
use crate::show::Mood;
use crate::{config, context, terminal};

/// What this computer has. Reading it touches the disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Whether Docker commands use hideCore.
    pub in_use: bool,
    /// Whether they never have: the first start sees to it.
    pub first: bool,
    /// Whether they can go back to another engine.
    pub other: bool,
    /// Whether pages have names, which the user can turn off.
    pub pages: bool,
    /// The folder of the `docker` that hideCore brings, on a computer that
    /// has no other.
    pub add_to_path: Option<PathBuf>,
    /// Whether the terminals have that `docker` through a line of hideCore's.
    pub brought: bool,
    /// The other engines that run, to copy from.
    pub sources: Vec<Source>,
    /// Whether the one that the user had is closed: it has to be opened first.
    pub closed: bool,
}

/// What the app calls the only other engine there is. It names one only where
/// the user has to choose between several.
pub const OTHER: &str = "the other engine";

/// The engine that the user had, if it runs, and otherwise those that do. With
/// that, whether there is only a closed one.
fn offered(all: Vec<Source>) -> (Vec<Source>, bool) {
    let (mut running, closed): (Vec<_>, Vec<_>) = all.into_iter().partition(|one| one.runs);
    if running.iter().any(|one| one.used) {
        running.retain(|one| one.used);
    }
    if let [only] = running.as_mut_slice() {
        OTHER.clone_into(&mut only.name);
    }
    let only_closed = running.is_empty() && !closed.is_empty();
    (running, only_closed)
}

impl Facts {
    pub fn read(paths: &Paths, home: &Path) -> Self {
        let docker_config = context::docker_config(home);
        let domains = config::read(&paths.config_file)
            .map(|config| config.domains)
            .unwrap_or_default();
        let bin = terminal::folder(&paths.data_dir);
        let brought = terminal::is_on(&paths.data_dir);
        // The user may have put the folder on the `PATH` themselves: the shell knows.
        let missing = !brought
            && bin.join("docker").exists()
            && !has_docker(home, &bin)
            && !terminal::have_docker(&paths.data_dir, home);
        let used = context::others(&docker_config, &paths.data_dir);
        let (sources, closed) = offered(migrate::sources(
            &docker_config,
            home,
            &paths.docker_socket,
            used.as_deref(),
        ));
        Self {
            in_use: context::is_current(&docker_config),
            first: !context::was_taken(&paths.data_dir),
            other: context::has_other(&docker_config, &paths.data_dir),
            pages: domains.enabled,
            add_to_path: missing.then_some(bin),
            brought,
            sources,
            closed,
        }
    }
}

/// Whether the user's terminal finds a `docker` other than the one in `ours`.
/// An app opened from the desktop does not see the terminal's `PATH`, so the
/// places where engines and Homebrew put it count too.
fn has_docker(home: &Path, ours: &Path) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let usual = ["/usr/local/bin", "/opt/homebrew/bin"].map(PathBuf::from);
    let engines = [".orbstack/bin", ".docker/bin", ".rd/bin"].map(|folder| home.join(folder));
    std::env::split_paths(&path)
        .chain(usual)
        .chain(engines)
        .filter(|folder| folder != ours)
        .any(|folder| folder.join("docker").is_file())
}

/// Points Docker at hideCore's context, which is made if it is missing.
pub fn use_hidecore(paths: &Paths, home: &Path) -> std::io::Result<()> {
    let docker_config = context::docker_config(home);
    context::install(&docker_config, &paths.docker_socket)?;
    context::take(&docker_config, &paths.data_dir)
}

/// Has the terminals find the `docker` that hideCore brings.
pub fn add_to_terminals(paths: &Paths, home: &Path) -> std::io::Result<()> {
    match terminal::offer_again(&paths.data_dir, home)? {
        terminal::Found::No => Err(std::io::Error::other(format!(
            "hideCore does not know this shell: add {} to your PATH",
            terminal::folder(&paths.data_dir).display()
        ))),
        _ => Ok(()),
    }
}

/// Points Docker back at the context it used, or at the default one.
pub fn use_before(paths: &Paths, home: &Path) -> std::io::Result<()> {
    context::give_back(&context::docker_config(home), &paths.data_dir)
}

/// The parts of hideCore's start, in order, and how each is. `asked` says
/// whether the app is starting the daemon, or failed to.
pub fn steps(snapshot: &Snapshot, asked: Mood) -> [(&'static str, Mood); 3] {
    let quiet = Mood::Quiet;
    let (service, linux, docker) = match snapshot.engine {
        None => (asked, quiet, quiet),
        Some(EngineState::Starting) => (Mood::Good, Mood::Going, quiet),
        Some(EngineState::Running) if snapshot.loaded => (Mood::Good, Mood::Good, Mood::Good),
        Some(EngineState::Running) if snapshot.problem.is_some() => {
            (Mood::Good, Mood::Good, Mood::Bad)
        }
        Some(EngineState::Running) => (Mood::Good, Mood::Good, Mood::Going),
        // Paused, all of it is there and goes on at the first use.
        Some(EngineState::Frozen) => (Mood::Good, Mood::Good, Mood::Good),
        Some(EngineState::Stopped | EngineState::Stopping) => (Mood::Good, quiet, quiet),
    };
    [
        ("Background service", service),
        ("Linux", linux),
        ("Docker", docker),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_engine_is_named_only_where_there_is_a_choice() {
        let source = |name: &str, runs, used| Source {
            name: name.to_owned(),
            socket: PathBuf::from(format!("/run/{name}.sock")),
            runs,
            used,
        };
        let names = |all| {
            let (sources, closed) = offered(all);
            let names: Vec<_> = sources.into_iter().map(|one| one.name).collect();
            (names, closed)
        };
        let named = |list: &[&str]| list.iter().map(|&name| name.to_owned()).collect::<Vec<_>>();
        assert_eq!(names(vec![]), (vec![], false));
        assert_eq!(names(vec![source("a", false, true)]), (vec![], true));
        let one = vec![source("a", false, true), source("b", true, false)];
        assert_eq!(names(one), (named(&[OTHER]), false));
        let had = vec![source("a", true, true), source("b", true, false)];
        assert_eq!(names(had), (named(&[OTHER]), false));
        let two = vec![source("a", true, false), source("b", true, false)];
        assert_eq!(names(two), (named(&["a", "b"]), false));
    }

    #[test]
    fn the_start_goes_through_its_parts() {
        let moods = |engine, loaded| {
            let snapshot = Snapshot {
                engine,
                loaded,
                ..Snapshot::default()
            };
            steps(&snapshot, Mood::Going).map(|(_, mood)| mood)
        };
        use Mood::{Going, Good, Quiet};
        assert_eq!(moods(None, false), [Going, Quiet, Quiet]);
        let starting = Some(EngineState::Starting);
        assert_eq!(moods(starting, false), [Good, Going, Quiet]);
        let running = Some(EngineState::Running);
        assert_eq!(moods(running, false), [Good, Good, Going]);
        assert_eq!(moods(running, true), [Good, Good, Good]);
    }
}
