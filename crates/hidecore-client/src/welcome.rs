//! What the app says the first time it opens: how far hideCore's start is,
//! which engine Docker commands use, and what there is to bring from another.

use std::path::{Path, PathBuf};

use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;

use crate::live::Snapshot;
use crate::migrate::{self, Source};
use crate::show::Mood;
use crate::{config, context};

/// What this computer has. Reading it touches the disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Whether Docker commands use hideCore.
    pub in_use: bool,
    /// The context they use, unless it is the default one.
    pub context: Option<String>,
    /// Whether pages have names, which the user can turn off.
    pub pages: bool,
    /// The folder of the `docker` that hideCore brings, on a computer that
    /// has no other.
    pub add_to_path: Option<PathBuf>,
    pub sources: Vec<Source>,
}

impl Facts {
    pub fn read(paths: &Paths, home: &Path) -> Self {
        let docker_config = context::docker_config(home);
        let domains = config::read(&paths.config_file)
            .map(|config| config.domains)
            .unwrap_or_default();
        let bin = paths.data_dir.join("bin");
        Self {
            in_use: context::is_current(&docker_config),
            context: context::current(&docker_config),
            pages: domains.enabled,
            add_to_path: (bin.join("docker").exists() && !has_docker(home, &bin)).then_some(bin),
            sources: migrate::sources(&docker_config, home, &paths.docker_socket),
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
    context::switch_to(&docker_config, Some(context::NAME))
}

/// Points Docker back at the context it used, or at the default one.
pub fn use_before(home: &Path, before: Option<&str>) -> std::io::Result<()> {
    context::switch_to(&context::docker_config(home), before)
}

/// The parts of hideCore's start, in order, and how each is. `asked` says
/// whether the app is starting the daemon, or failed to.
pub fn steps(snapshot: &Snapshot, asked: Mood) -> [(&'static str, Mood); 3] {
    let quiet = Mood::Quiet;
    let (service, linux, docker) = match snapshot.engine {
        None => (asked, quiet, quiet),
        Some(EngineState::Starting) => (Mood::Good, Mood::Waiting, quiet),
        Some(EngineState::Running) if snapshot.loaded => (Mood::Good, Mood::Good, Mood::Good),
        Some(EngineState::Running) if snapshot.problem.is_some() => {
            (Mood::Good, Mood::Good, Mood::Bad)
        }
        Some(EngineState::Running) => (Mood::Good, Mood::Good, Mood::Waiting),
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
    fn the_start_goes_through_its_parts() {
        let moods = |engine, loaded| {
            let snapshot = Snapshot {
                engine,
                loaded,
                ..Snapshot::default()
            };
            steps(&snapshot, Mood::Waiting).map(|(_, mood)| mood)
        };
        use Mood::{Good, Quiet, Waiting};
        assert_eq!(moods(None, false), [Waiting, Quiet, Quiet]);
        let starting = Some(EngineState::Starting);
        assert_eq!(moods(starting, false), [Good, Waiting, Quiet]);
        let running = Some(EngineState::Running);
        assert_eq!(moods(running, false), [Good, Good, Waiting]);
        assert_eq!(moods(running, true), [Good, Good, Good]);
    }
}
