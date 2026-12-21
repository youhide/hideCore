//! What runs now, kept up to date (ADR 0018).
//!
//! [`Live`] follows the engine's state on the daemon's control socket, and
//! while the VM runs, Docker's events on the daemon's socket for watching.
//! That socket never starts the VM, never resumes it and does not count as
//! use, so an open window costs nothing: the VM idles as if nobody looked.
//! Only what the user asks for ([`Action`]) goes through the Docker socket,
//! which wakes the VM.
//!
//! Everything arrives as whole [`Snapshot`]s. `changed` is called, on one of
//! this module's threads, whenever there is a new one or a [`Logs`] grew.

use std::collections::{BTreeSet, VecDeque};
use std::io::{self, BufRead, BufReader};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::ClientMessage;
use serde_json::{Value, json};

use crate::control::Client;
use crate::docker::{Engine, Frames, Payload, Stopper, text};
use crate::logs::{Lines, LogLine};
use crate::model::{Container, ContainerState, Details, Image, Network, Usage, Volume, array};
use crate::time::Time;

/// How long to wait before connecting again, at first and at most.
const RETRY: (Duration, Duration) = (Duration::from_millis(200), Duration::from_secs(3));

/// Events come in bursts (a Compose project starting): they are gathered
/// until this much quiet, but never for longer than the second.
const GATHER: (Duration, Duration) = (Duration::from_millis(40), Duration::from_millis(400));

/// The lines of a container kept, and asked for at first.
const MOST_LINES: usize = 10_000;

/// The daemon's sockets.
#[derive(Clone, Debug)]
pub struct Sockets {
    pub control: PathBuf,
    /// The Docker API, for looking: nothing here counts as use.
    pub watch: PathBuf,
    /// The Docker API, for doing: a connection wakes the VM.
    pub docker: PathBuf,
}

impl Sockets {
    pub fn of(paths: &Paths) -> Self {
        Self {
            control: paths.control_socket.clone(),
            watch: paths.docker_watch_socket.clone(),
            docker: paths.docker_socket.clone(),
        }
    }
}

/// Everything known at one moment.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// `None` while no daemon answers.
    pub engine: Option<EngineState>,
    /// Why the daemon or Docker could not be followed, until they can.
    pub problem: Option<String>,
    /// Whether the lists were ever read: before that they are empty because
    /// nobody looked.
    pub loaded: bool,
    /// Sorted by name, all four. They stay as last seen while the VM is
    /// stopped.
    pub containers: Arc<Vec<Container>>,
    pub images: Arc<Vec<Image>>,
    pub volumes: Arc<Vec<Volume>>,
    pub networks: Arc<Vec<Network>>,
}

impl Snapshot {
    pub fn container(&self, id: &str) -> Option<&Container> {
        self.containers.iter().find(|container| container.id == id)
    }
}

/// Something the user asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    StartEngine,
    StopEngine,
    StartContainer(String),
    StopContainer(String),
    RestartContainer(String),
    UnpauseContainer(String),
    /// Stops it first when it runs. Its volumes stay.
    RemoveContainer(String),
    /// By a tag, which only removes the image with its last one, or by ID.
    RemoveImage(String),
    RemoveVolume(String),
    RemoveNetwork(String),
}

pub struct Live {
    shared: Arc<Shared>,
}

struct Shared {
    sockets: Sockets,
    changed: Box<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
    /// Told on every change of `state`.
    news: Condvar,
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    closed: bool,
    /// What the two threads wait on, to end it.
    control: Option<Stopper>,
    events: Option<Stopper>,
}

impl Live {
    pub fn start(sockets: Sockets, changed: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            sockets,
            changed: Box::new(changed),
            state: Mutex::default(),
            news: Condvar::new(),
        });
        for (name, follow) in [
            ("daemon", Shared::follow_daemon as fn(&Shared)),
            ("docker", Shared::follow_docker),
        ] {
            let shared = shared.clone();
            spawn(name, move || follow(&shared));
        }
        Self { shared }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.state().snapshot.clone()
    }

    /// Does `action` on a thread of its own, then calls `done` there.
    pub fn act(&self, action: Action, done: impl FnOnce(io::Result<()>) + Send + 'static) {
        let sockets = self.shared.sockets.clone();
        spawn("action", move || done(act(&sockets, &action)));
    }

    /// Looks closer at a container, on a thread of its own.
    pub fn details(&self, id: &str, done: impl FnOnce(io::Result<Details>) + Send + 'static) {
        let (watch, id) = (self.shared.sockets.watch.clone(), id.to_owned());
        spawn("details", move || {
            done(Engine::connect(&watch).and_then(|engine| details(&engine, &id)));
        });
    }

    /// Follows a container's output until the [`Logs`] is dropped, through
    /// the container's restarts and the VM's.
    pub fn logs(&self, id: &str) -> Logs {
        let logs = Arc::new(LogsShared::default());
        let (shared, weak, id) = (self.shared.clone(), Arc::downgrade(&logs), id.to_owned());
        spawn("logs", move || shared.follow_logs(&id, &weak));
        Logs { shared: logs }
    }

    /// Follows what a container uses, a sample a second, until the
    /// [`Watching`] is dropped or the container stops.
    pub fn usage(&self, id: &str, mut on: impl FnMut(Usage) + Send + 'static) -> Watching {
        let watching = Arc::new(Mutex::new(Stop::Open(None)));
        let (watch, weak, id) = (
            self.shared.sockets.watch.clone(),
            Arc::downgrade(&watching),
            id.to_owned(),
        );
        spawn("usage", move || {
            let mut follow = || -> io::Result<()> {
                let engine = Engine::connect(&watch)?;
                let samples = engine.stream(
                    "GET",
                    &format!("/containers/{id}/stats"),
                    &[("stream", "1")],
                    Payload::Nothing,
                )?;
                if !Stop::arm(&weak, samples.stopper()?) {
                    return Ok(());
                }
                for line in BufReader::new(samples).lines() {
                    let sample: Value = serde_json::from_str(&line?).map_err(io::Error::other)?;
                    if let Some(usage) = Usage::read(&sample) {
                        on(usage);
                    }
                }
                Ok(())
            };
            // It ends with the container or the VM, whose states say it.
            let _ = follow();
        });
        Watching { _stop: watching }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.closed = true;
        state.control = None;
        state.events = None;
        self.shared.news.notify_all();
    }
}

/// Names the threads, for whoever debugs them.
fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    thread::Builder::new()
        .name(format!("live-{name}"))
        .spawn(run)
        .expect("the system starts a thread");
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("never poisoned")
    }

    /// Changes the snapshot and tells everyone, when `change` says that it
    /// did something.
    fn update(&self, change: impl FnOnce(&mut Snapshot) -> bool) {
        let mut state = self.state();
        if state.closed || !change(&mut state.snapshot) {
            return;
        }
        self.news.notify_all();
        drop(state);
        (self.changed)();
    }

    /// Waits until `ready`, or for `timeout`. False once this is closed.
    fn wait(&self, timeout: Option<Duration>, ready: impl Fn(&Snapshot) -> bool) -> bool {
        let state = self.state();
        let waiting = |state: &mut State| !state.closed && !ready(&state.snapshot);
        let state = match timeout {
            Some(timeout) => {
                self.news
                    .wait_timeout_while(state, timeout, waiting)
                    .expect("never poisoned")
                    .0
            }
            None => self
                .news
                .wait_while(state, waiting)
                .expect("never poisoned"),
        };
        !state.closed
    }

    fn follow_daemon(&self) {
        let mut retry = RETRY.0;
        loop {
            let ended = self.daemon_session(&mut retry);
            self.set_engine(None, ended.err().map(|error| error.to_string()));
            if !self.wait(Some(retry), |_| false) {
                return;
            }
            retry = (retry * 2).min(RETRY.1);
        }
    }

    /// One connection to the daemon, to its end. No daemon is not an error:
    /// hideCore is off.
    fn daemon_session(&self, retry: &mut Duration) -> io::Result<()> {
        let Some(mut client) = Client::connect(&self.sockets.control)? else {
            return Ok(());
        };
        {
            let mut state = self.state();
            if state.closed {
                return Ok(());
            }
            state.control = Some(client.stopper()?);
        }
        client.watch()?;
        loop {
            match client.next_status() {
                Ok(status) => {
                    *retry = RETRY.0;
                    self.set_engine(Some(status.state), None);
                }
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    fn set_engine(&self, engine: Option<EngineState>, problem: Option<String>) {
        if !engine.is_some_and(EngineState::is_up) {
            // Whatever the daemon does with the connection.
            self.state().events = None;
        }
        self.update(|snapshot| {
            if snapshot.engine == engine && snapshot.problem == problem {
                return false;
            }
            snapshot.engine = engine;
            snapshot.problem = problem;
            if !engine.is_some_and(EngineState::is_up)
                && snapshot.containers.iter().any(|one| one.state.is_up())
            {
                // Nothing runs in a VM that does not.
                for container in Arc::make_mut(&mut snapshot.containers) {
                    if container.state.is_up() {
                        container.state = ContainerState::Exited;
                        container.health = None;
                        container.ports.clear();
                    }
                }
            }
            true
        });
    }

    fn follow_docker(&self) {
        let mut retry = RETRY.0;
        while self.wait(None, |snapshot| {
            snapshot.engine == Some(EngineState::Running)
        }) {
            let begun = Instant::now();
            let ended = self.docker_session();
            self.state().events = None;
            if begun.elapsed() > RETRY.1 {
                retry = RETRY.0;
            }
            // The VM may have just stopped, and the daemon is about to say so.
            if !self.wait(Some(retry), |snapshot| {
                snapshot.engine != Some(EngineState::Running)
            }) {
                return;
            }
            retry = (retry * 2).min(RETRY.1);
            if let Err(error) = ended {
                self.update(|snapshot| {
                    let running = snapshot.engine == Some(EngineState::Running);
                    let problem = running.then(|| format!("Docker: {error}"));
                    let new = running && snapshot.problem != problem;
                    if new {
                        snapshot.problem = problem;
                    }
                    new
                });
            }
        }
    }

    /// One stream of Docker's events, to its end, with the lists read again
    /// for what they touch.
    fn docker_session(&self) -> io::Result<()> {
        let engine = Engine::connect(&self.sockets.watch)?;
        let kinds = json!({ "type": Kind::ALL.map(Kind::name) }).to_string();
        // Before the lists, or a change in between would be missed.
        let events = engine.stream("GET", "/events", &[("filters", &kinds)], Payload::Nothing)?;
        {
            let mut state = self.state();
            if state.closed || state.snapshot.engine != Some(EngineState::Running) {
                return Ok(());
            }
            state.events = Some(events.stopper()?);
        }
        let (tell, told) = mpsc::channel();
        spawn("events", move || {
            for line in BufReader::new(events).lines() {
                let Ok(event) = line.map(|line| serde_json::from_str(&line).unwrap_or_default())
                else {
                    return;
                };
                if let Some(kind) = touched(&event)
                    && tell.send(kind).is_err()
                {
                    return;
                }
            }
        });
        let mut touched = BTreeSet::from(Kind::ALL);
        loop {
            self.read_lists(&engine, &touched)?;
            touched.clear();
            let Ok(first) = told.recv() else {
                return Ok(());
            };
            touched.insert(first);
            let deadline = Instant::now() + GATHER.1;
            while Instant::now() < deadline {
                match told.recv_timeout(GATHER.0) {
                    Ok(kind) => touched.insert(kind),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                };
            }
        }
    }

    fn read_lists(&self, engine: &Engine, kinds: &BTreeSet<Kind>) -> io::Result<()> {
        let mut lists = Lists::default();
        for kind in kinds {
            match kind {
                Kind::Container => {
                    let list = engine.get("/containers/json", &[("all", "1")])?;
                    lists.containers = Some(read(&list, Container::read, |one| one.name.clone()));
                }
                Kind::Image => {
                    let list = engine.get("/images/json", &[])?;
                    lists.images = Some(read(&list, Image::read, |one| {
                        // Those without a name come last.
                        (one.tags.is_empty(), one.tags.clone())
                    }));
                }
                Kind::Volume => {
                    let list = engine.get("/volumes", &[])?;
                    lists.volumes =
                        Some(read(&list["Volumes"], Volume::read, |one| one.name.clone()));
                }
                Kind::Network => {
                    let list = engine.get("/networks", &[])?;
                    lists.networks = Some(read(&list, Network::read, |one| one.name.clone()));
                }
            }
        }
        self.update(|snapshot| {
            // Too late: the VM stopped, and `set_engine` had the last word.
            if !snapshot.engine.is_some_and(EngineState::is_up) {
                return false;
            }
            let first = !std::mem::replace(&mut snapshot.loaded, true);
            let healed = snapshot.problem.take().is_some();
            let mut changed = first || healed;
            changed |= replace(&mut snapshot.containers, lists.containers);
            changed |= replace(&mut snapshot.images, lists.images);
            changed |= replace(&mut snapshot.volumes, lists.volumes);
            changed |= replace(&mut snapshot.networks, lists.networks);
            changed
        });
        Ok(())
    }

    fn follow_logs(&self, id: &str, logs: &Weak<LogsShared>) {
        let mut last = None;
        let running = |snapshot: &Snapshot| {
            snapshot.engine == Some(EngineState::Running)
                && snapshot
                    .container(id)
                    .is_some_and(|container| container.state.is_up())
        };
        // At first even of a container that is stopped; then again whenever
        // it runs.
        let mut ready = self.wait(None, |snapshot| {
            snapshot.engine == Some(EngineState::Running)
        });
        while ready {
            let result = self.log_session(id, &mut last, logs);
            let Some(shared) = logs.upgrade() else {
                return;
            };
            shared.lines().problem = match result {
                // The connection goes with the VM.
                Err(error) if error.kind() != io::ErrorKind::UnexpectedEof => {
                    Some(error.to_string())
                }
                _ => None,
            };
            drop(shared);
            (self.changed)();
            // The list says a moment later that the container stopped.
            ready = self.wait(Some(RETRY.0), |_| false);
            while ready && !self.is(running) {
                if logs.strong_count() == 0 {
                    return;
                }
                ready = self.wait(Some(RETRY.1), running);
            }
        }
    }

    fn is(&self, what: impl Fn(&Snapshot) -> bool) -> bool {
        what(&self.state().snapshot)
    }

    /// One stream of a container's output, from after `last`, to its end.
    fn log_session(
        &self,
        id: &str,
        last: &mut Option<Time>,
        logs: &Weak<LogsShared>,
    ) -> io::Result<()> {
        let engine = Engine::connect(&self.sockets.watch)?;
        let terminal = details(&engine, id)?.terminal;
        let since = last.map(|time| format!("{}.{:09}", time.secs, time.nanos));
        let tail = MOST_LINES.to_string();
        let mut query = vec![
            ("follow", "1"),
            ("stdout", "1"),
            ("stderr", "1"),
            ("timestamps", "1"),
            ("tail", tail.as_str()),
        ];
        if let Some(since) = &since {
            query.push(("since", since));
        }
        let output = engine.stream(
            "GET",
            &format!("/containers/{id}/logs"),
            &query,
            Payload::Nothing,
        )?;
        match logs.upgrade() {
            Some(logs)
                if logs
                    .stop
                    .lock()
                    .expect("never poisoned")
                    .set(output.stopper()?) => {}
            _ => return Ok(()),
        }
        let mut lines = Lines::default();
        let before = *last;
        let mut add = |new: Vec<LogLine>| -> io::Result<()> {
            // `since` includes its own moment.
            let new: Vec<_> = new
                .into_iter()
                .filter(|line| line.time.is_none() || line.time > before)
                .collect();
            if new.is_empty() {
                return Ok(());
            }
            *last = new.iter().filter_map(|line| line.time).max().max(*last);
            let logs = logs.upgrade().ok_or(io::ErrorKind::UnexpectedEof)?;
            logs.lines().add(new);
            (self.changed)();
            Ok(())
        };
        let mut reader = BufReader::with_capacity(64 * 1024, output);
        if terminal {
            loop {
                let bytes = reader.fill_buf()?;
                if bytes.is_empty() {
                    break;
                }
                let new = lines.push(false, bytes);
                let read = bytes.len();
                reader.consume(read);
                add(new)?;
            }
        } else {
            Frames::new(reader).read(|is_error, bytes| add(lines.push(is_error, bytes)))?;
        }
        add(lines.finish())
    }
}

#[derive(Default)]
struct Lists {
    containers: Option<Vec<Container>>,
    images: Option<Vec<Image>>,
    volumes: Option<Vec<Volume>>,
    networks: Option<Vec<Network>>,
}

/// Puts a list just read in the snapshot. False when it is the same.
fn replace<T: PartialEq>(current: &mut Arc<Vec<T>>, new: Option<Vec<T>>) -> bool {
    match new {
        Some(new) if **current != new => {
            *current = Arc::new(new);
            true
        }
        _ => false,
    }
}

fn read<T, K: Ord>(list: &Value, read: impl Fn(&Value) -> T, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut list: Vec<_> = array(list).iter().map(read).collect();
    list.sort_by_cached_key(key);
    list
}

/// What Docker's events are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Container,
    Image,
    Volume,
    Network,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Container, Self::Image, Self::Volume, Self::Network];

    fn name(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Image => "image",
            Self::Volume => "volume",
            Self::Network => "network",
        }
    }
}

/// The list an event changes, if any. A health check alone makes three
/// events that change none, every few seconds.
fn touched(event: &Value) -> Option<Kind> {
    let kind = text(&event["Type"]);
    let action = text(&event["Action"]);
    let idle = [
        "exec_", "attach", "detach", "resize", "top", "copy", "export",
    ];
    if idle.iter().any(|prefix| action.starts_with(prefix)) {
        return None;
    }
    Kind::ALL.into_iter().find(|one| one.name() == kind)
}

fn details(engine: &Engine, id: &str) -> io::Result<Details> {
    engine
        .get(&format!("/containers/{id}/json"), &[])
        .map(|value| Details::read(&value))
}

fn act(sockets: &Sockets, action: &Action) -> io::Result<()> {
    if let Action::StartEngine | Action::StopEngine = action {
        let mut client = Client::connect(&sockets.control)?
            .ok_or_else(|| io::Error::other("hideCore is not running"))?;
        let message = if *action == Action::StartEngine {
            ClientMessage::Start
        } else {
            ClientMessage::Stop
        };
        return client.ask(&message).map(drop);
    }
    let engine = Engine::connect(&sockets.docker)?;
    let container = |id: &str, what: &str| {
        engine
            .post(&format!("/containers/{id}/{what}"), &[], Payload::Nothing)
            .map(drop)
    };
    match action {
        Action::StartEngine | Action::StopEngine => unreachable!("done above"),
        Action::StartContainer(id) => container(id, "start"),
        Action::StopContainer(id) => container(id, "stop"),
        Action::RestartContainer(id) => container(id, "restart"),
        Action::UnpauseContainer(id) => container(id, "unpause"),
        Action::RemoveContainer(id) => {
            engine.delete(&format!("/containers/{id}"), &[("force", "1")])
        }
        Action::RemoveImage(name) => engine.delete(&format!("/images/{name}"), &[]),
        Action::RemoveVolume(name) => engine.delete(&format!("/volumes/{name}"), &[]),
        Action::RemoveNetwork(id) => engine.delete(&format!("/networks/{id}"), &[]),
    }
}

/// How to end a stream that another thread reads.
enum Stop {
    /// Its connection, once there is one.
    Open(Option<Stopper>),
    Closed,
}

impl Default for Stop {
    fn default() -> Self {
        Self::Open(None)
    }
}

impl Stop {
    /// Gives it the connection to end. False when it was ended already.
    fn set(&mut self, stopper: Stopper) -> bool {
        match self {
            Self::Open(current) => {
                *current = Some(stopper);
                true
            }
            Self::Closed => false,
        }
    }

    fn arm(this: &Weak<Mutex<Self>>, stopper: Stopper) -> bool {
        this.upgrade()
            .is_some_and(|stop| stop.lock().expect("never poisoned").set(stopper))
    }
}

/// Something followed until this is dropped.
pub struct Watching {
    _stop: Arc<Mutex<Stop>>,
}

/// A container's output, growing.
pub struct Logs {
    shared: Arc<LogsShared>,
}

#[derive(Default)]
struct LogsShared {
    lines: Mutex<LogLines>,
    stop: Mutex<Stop>,
}

impl LogsShared {
    fn lines(&self) -> MutexGuard<'_, LogLines> {
        self.lines.lock().expect("never poisoned")
    }
}

/// The last lines of a container, up to ten thousand.
#[derive(Default)]
pub struct LogLines {
    pub lines: VecDeque<Arc<LogLine>>,
    /// How many came before the first one kept.
    pub dropped: usize,
    /// Why they could not be read.
    pub problem: Option<String>,
}

impl LogLines {
    fn add(&mut self, new: Vec<LogLine>) {
        for line in new {
            // Docker reads the two outputs apart, and may hand over a line
            // of one before an earlier line of the other.
            let later = self
                .lines
                .iter()
                .rev()
                .take(100)
                .take_while(|kept| line.time.is_some() && kept.time > line.time)
                .count();
            let place = self.lines.len() - later;
            self.lines.insert(place, Arc::new(line));
        }
        let excess = self.lines.len().saturating_sub(MOST_LINES);
        self.lines.drain(..excess);
        self.dropped += excess;
    }
}

impl Logs {
    /// The lines now. New ones wait while this is held: keep it short.
    pub fn lines(&self) -> MutexGuard<'_, LogLines> {
        self.shared.lines()
    }
}

impl Drop for Logs {
    fn drop(&mut self) {
        *self.shared.stop.lock().expect("never poisoned") = Stop::Closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_touch_lists() {
        let event = |kind: &str, action: &str| touched(&json!({ "Type": kind, "Action": action }));
        assert_eq!(event("container", "start"), Some(Kind::Container));
        assert_eq!(
            event("container", "health_status: healthy"),
            Some(Kind::Container)
        );
        assert_eq!(event("container", "exec_start: /bin/sh -c true"), None);
        assert_eq!(event("network", "connect"), Some(Kind::Network));
        assert_eq!(event("builder", "prune"), None);
    }

    #[test]
    fn both_outputs_in_the_order_of_time() {
        let line = |nanos| LogLine {
            text: String::new(),
            time: Some(Time { secs: 5, nanos }),
            is_error: false,
        };
        let mut lines = LogLines::default();
        lines.add([1, 4, 2, 3, 5, 5].map(line).into());
        let order: Vec<_> = lines
            .lines
            .iter()
            .map(|line| line.time.unwrap().nanos)
            .collect();
        assert_eq!(order, [1, 2, 3, 4, 5, 5]);
    }

    #[test]
    fn only_the_last_lines_are_kept() {
        let line = |number: usize| LogLine {
            text: number.to_string(),
            time: None,
            is_error: false,
        };
        let mut lines = LogLines::default();
        lines.add((0..MOST_LINES).map(line).collect());
        lines.add((0..3).map(line).collect());
        assert_eq!((lines.lines.len(), lines.dropped), (MOST_LINES, 3));
        assert_eq!(lines.lines[0].text, "3");
    }
}
