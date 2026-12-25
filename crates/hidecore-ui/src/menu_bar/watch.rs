//! What the icon tells, from what the engine has: whether it works, and what came up or
//! went down since the last look.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use hidecore_client::builds::BuildState;
use hidecore_client::live::Snapshot;
use hidecore_client::model::ContainerState;
use hidecore_core::model::EngineState;

use super::icon::{Event, Mood};
use crate::daemon::Start;

/// The same is not told again for so long: a container that keeps on failing would have
/// the icon never rest.
const AGAIN: Duration = Duration::from_secs(60);

/// How a program ends that was told to: by Ctrl+C, by force, and by `docker stop`.
const TOLD_TO: [i32; 3] = [130, 137, 143];

/// `busy` while the app itself does something to an item.
pub fn mood(snapshot: &Snapshot, start: &Start, busy: bool) -> Mood {
    let builds = || {
        let mut builds = snapshot.builds.iter();
        builds.any(|build| build.state == BuildState::Running)
    };
    match snapshot.engine {
        None if *start == Start::Going => Mood::Starting,
        None | Some(EngineState::Stopped | EngineState::Stopping) => Mood::Asleep,
        Some(EngineState::Starting) => Mood::Starting,
        Some(EngineState::Running) if busy || builds() => Mood::Working,
        // Paused while idle it is there as soon as anybody asks.
        Some(EngineState::Running | EngineState::Frozen) => Mood::Awake,
    }
}

#[derive(Default)]
pub struct Watch {
    /// What ran at the last look. `None` before the first, which tells nothing: nobody
    /// knows since when it runs.
    ran: Option<BTreeSet<String>>,
    told: HashMap<(String, Event), Instant>,
}

impl Watch {
    pub fn look(&mut self, snapshot: &Snapshot, now: Instant) -> Option<Event> {
        if !snapshot.loaded || !snapshot.engine.is_some_and(EngineState::is_up) {
            self.ran = None;
            return None;
        }
        // A pod comes and goes as Kubernetes sees fit.
        let containers = snapshot.own();
        let machines = snapshot.machines.iter();
        let runs: BTreeSet<_> = containers
            .filter(|container| container.state.is_up())
            .map(|container| container.id.clone())
            .chain(
                machines
                    .filter(|machine| machine.running)
                    .map(|machine| format!("machine {}", machine.name)),
            )
            .collect();
        let ran = self.ran.replace(runs)?;
        let runs = self.ran.as_ref().expect("just put there");

        let came = runs.difference(&ran).map(|id| (id.clone(), Event::Up));
        let failed = snapshot.own().filter(|container| {
            let badly = container
                .exit_code
                .is_some_and(|code| code != 0 && !TOLD_TO.contains(&code));
            let ended = match container.state {
                ContainerState::Exited => badly,
                ContainerState::Restarting | ContainerState::Dead => true,
                _ => false,
            };
            ended && ran.contains(&container.id)
        });
        let failed = failed.map(|container| (container.id.clone(), Event::Failed));
        let events: Vec<_> = came.chain(failed).collect();

        self.told
            .retain(|_, told| now.saturating_duration_since(*told) < AGAIN);
        let news = events.into_iter().filter(|event| {
            let new = !self.told.contains_key(event);
            if new {
                self.told.insert(event.clone(), now);
            }
            new
        });
        news.map(|(_, event)| event).max()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hidecore_client::model::{Container, Labels};

    use super::*;

    fn with(containers: &[(&str, ContainerState, Option<i32>)]) -> Snapshot {
        let container = |&(id, state, exit_code): &(&str, _, _)| Container {
            id: id.to_owned(),
            name: id.to_owned(),
            image: String::new(),
            image_id: String::new(),
            state,
            exit_code,
            health: None,
            created: 0,
            ports: Vec::new(),
            volumes: Vec::new(),
            networks: Vec::new(),
            labels: Labels::new(),
        };
        Snapshot {
            engine: Some(EngineState::Running),
            loaded: true,
            containers: Arc::new(containers.iter().map(container).collect()),
            ..Snapshot::default()
        }
    }

    #[test]
    fn it_tells_what_came_up_and_what_failed() {
        use ContainerState::{Exited, Running};
        let now = Instant::now();
        let mut watch = Watch::default();
        let up = with(&[("web", Running, None)]);
        // Nobody saw it start.
        assert_eq!(watch.look(&up, now), None);
        let both = with(&[("web", Running, None), ("db", Running, None)]);
        assert_eq!(watch.look(&both, now), Some(Event::Up));
        assert_eq!(watch.look(&both, now), None);
        // As `docker stop` ends them, or as they end by themselves when all is done.
        let stopped = with(&[("web", Exited, Some(143)), ("db", Exited, Some(0))]);
        assert_eq!(watch.look(&stopped, now), None);

        let later = now + AGAIN;
        assert_eq!(watch.look(&both, later), Some(Event::Up));
        let failed = with(&[("web", Exited, Some(1)), ("db", Running, None)]);
        assert_eq!(watch.look(&failed, later), Some(Event::Failed));
    }

    #[test]
    fn one_that_keeps_failing_is_told_once_a_minute() {
        use ContainerState::{Restarting, Running};
        let now = Instant::now();
        let mut watch = Watch::default();
        let (up, down) = (
            with(&[("web", Running, None)]),
            with(&[("web", Restarting, Some(1))]),
        );
        let mut told = Vec::new();
        for second in 0..150 {
            let snapshot = if second % 2 == 0 { &up } else { &down };
            told.extend(watch.look(snapshot, now + Duration::from_secs(second)));
        }
        let failed = told.iter().filter(|event| **event == Event::Failed);
        assert_eq!(failed.count(), 3);
    }

    #[test]
    fn waking_up_is_no_news_of_containers() {
        let up = with(&[("web", ContainerState::Running, None)]);
        let mut asleep = up.clone();
        asleep.engine = Some(EngineState::Stopped);
        let mut watch = Watch::default();
        for snapshot in [&up, &asleep, &up] {
            assert_eq!(watch.look(snapshot, Instant::now()), None);
        }
    }

    #[test]
    fn it_works_while_somebody_waits_for_something() {
        let mut snapshot = with(&[]);
        let mood = |snapshot: &Snapshot, busy| mood(snapshot, &Start::NotAsked, busy);
        assert_eq!(mood(&snapshot, false), Mood::Awake);
        assert_eq!(mood(&snapshot, true), Mood::Working);
        snapshot.engine = Some(EngineState::Frozen);
        assert_eq!(mood(&snapshot, false), Mood::Awake);
        snapshot.engine = Some(EngineState::Starting);
        assert_eq!(mood(&snapshot, true), Mood::Starting);
        snapshot.engine = None;
        assert_eq!(mood(&snapshot, false), Mood::Asleep);
        assert_eq!(super::mood(&snapshot, &Start::Going, false), Mood::Starting);
    }
}
