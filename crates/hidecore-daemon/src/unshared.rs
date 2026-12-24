//! A folder of this computer that is not shared, and that a container is to have. Docker
//! does not find it, and makes an empty one in its place, inside of the engine: the
//! container starts and has none of the user's files. So the daemon says no before that,
//! and what to do.
//!
//! It is only a help. Where anything about it cannot be told, Docker is asked as if this
//! were not here.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use hidecore_core::config::Config;
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
use hidecore_core::paths::Paths;
use hidecore_core::shared::Shared;

use crate::agent::Agent;
use crate::api::Refuse;
use crate::engine::{Backend, Engine};

/// How long the agent has to say what is there.
const PATIENCE: Duration = Duration::from_secs(2);

/// The rule, by the settings that the engine began with and by those of now.
pub struct Rule {
    began: Config,
    paths: Paths,
}

impl Rule {
    pub fn new(began: Config, paths: Paths) -> Self {
        Self { began, paths }
    }

    /// Those of `folders`, which are paths for the engine, that it is not to have, each with
    /// the reason.
    fn against(&self, mut folders: Vec<String>) -> Vec<(String, String)> {
        folders.sort();
        folders.dedup();
        let shared = Shared::of(&self.began, &self.paths);
        // What is wrong with the file, Settings says.
        let shared = match Config::load(&self.paths.config_file) {
            Ok(now) => shared.soon(&now, &self.paths),
            Err(_) => shared,
        };
        let reasons = folders.into_iter().filter_map(|folder| {
            let why = shared.refuses(&folder)?;
            Some((folder, why))
        });
        reasons.collect()
    }
}

pub fn refuse<B: Backend>(engine: &Arc<Engine<B>>, rule: Rule) -> Refuse {
    let (engine, rule) = (engine.clone(), Arc::new(rule));
    Arc::new(move |folders| {
        let (engine, rule) = (engine.clone(), rule.clone());
        Box::pin(async move {
            // The folders may be on a disk that has to wake up.
            let against = tokio::task::spawn_blocking(move || rule.against(folders));
            let mut against = against.await.ok().filter(|folders| !folders.is_empty())?;
            let folders = against.iter().map(|(folder, _)| folder.clone()).collect();
            let missing = tokio::time::timeout(PATIENCE, missing(&engine, folders)).await;
            match missing {
                Ok(Ok(missing)) => {
                    against.retain(|(folder, _)| missing.contains(folder));
                    against.into_iter().next().map(|(_, why)| why)
                }
                Ok(Err(error)) => {
                    log!("what the engine has of the computer's folders: {error}");
                    None
                }
                Err(_) => None,
            }
        })
    })
}

/// Those that the engine has nothing at. Its own system has some of the names too, such as
/// `/etc/localtime`, and Docker's socket.
async fn missing<B: Backend>(engine: &Engine<B>, paths: Vec<String>) -> io::Result<Vec<String>> {
    let Some(stream) = engine.connect_running(AGENT_PORT).await? else {
        return Ok(Vec::new());
    };
    let mut agent = Agent::greet(stream).await?;
    match agent.ask(&HostMessage::AreThere { paths }).await? {
        AgentMessage::Missing { paths } => Ok(paths),
        other => Err(io::Error::other(format!("unexpected answer {other:?}"))),
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::engine::tests::FakeBackend;

    #[tokio::test(flavor = "multi_thread")]
    async fn only_what_the_engine_does_not_have_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        let mut config = Config::default();
        config.shares.paths.clear();
        std::fs::create_dir_all(paths.config_file.parent().unwrap()).unwrap();
        let says = |shares: &str| {
            let text = format!("[shares]\npaths = [{shares}]\n");
            std::fs::write(&paths.config_file, text).unwrap();
        };
        says("");
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let refuse = refuse(&engine, Rule::new(config, paths.clone()));
        let folders = || vec![folder.to_string_lossy().into_owned()];
        assert_eq!(refuse(folders()).await, None, "nobody to ask");
        engine.machine().await.unwrap();
        let why = refuse(folders()).await.unwrap();
        assert!(why.contains(&*folder.to_string_lossy()), "{why}");
        assert!(why.contains("Settings, Shared folders"), "{why}");
        // Added since, and the engine has not started again.
        says(&format!("'{}'", folder.display()));
        let why = refuse(folders()).await.unwrap();
        assert!(why.contains("once hideCore starts again"), "{why}");
        assert_eq!(refuse(vec!["/".into()]).await, None, "the engine has one");
    }
}
