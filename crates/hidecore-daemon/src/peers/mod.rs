//! The user's other computers (ADR 0045): the two switches, who is paired, and the builders
//! that this computer has for others. Off, it is nothing but a socket of this computer's.
//!
//! - [`for_others`]: what listens, and the connections of those that build here.
//! - [`page`]: the pairing page.
//! - [`socket`]: what the app and the command line ask.
//! - [`on_others`]: the sender's side.

mod for_others;
pub mod keep;
pub mod net;
mod on_others;
mod page;
pub mod socket;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use hidecore_client::config;
use hidecore_core::builder::{Limits, Whose};
use hidecore_core::config::BuildsConfig;
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::machine::Progress;
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;
use hidecore_core::peers::{ForOthers, Guest, Id, Now, OnOthers, Side};
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_peers::key::PublicKey;
use hidecore_peers::pairs::{Keeper, List, Opened, Pairs, Rights};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::agent::Agent;
use crate::engine::{Backend, Engine};

/// Which computer a key is: the beginning of its hash.
pub fn id(key: &PublicKey) -> Id {
    let hash = ring::digest::digest(&ring::digest::SHA256, &key.to_der());
    let digits: String = hash.as_ref()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Whose::try_from(digits).expect("32 digits of hexadecimal")
}

/// The disk of this computer: what is free, and how large it is.
#[derive(Clone, Copy, Debug)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

impl Space {
    /// Less than 5 GB or a twentieth of the disk, whichever is less, stops the builders.
    fn is_little(self) -> bool {
        self.free < (5 << 30).min(self.total / 20)
    }
}

/// How long what takes time takes, which tests shorten.
#[derive(Clone, Copy, Debug)]
pub struct Times {
    /// A connection with no byte either way for this long ends.
    pub idle: Duration,
    /// For what the other direction still says, once one has ended.
    pub last_words: Duration,
    /// A port that is taken is tried again.
    pub retry: Duration,
    /// The computer's networks are looked at again.
    pub networks: Duration,
    /// The free room is looked at while a builder runs.
    pub room: Duration,
    /// The sizes are asked for while somebody watches.
    pub sizes: Duration,
    /// When a computer was last here is written down.
    pub seen: Duration,
}

impl Default for Times {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(60 * 60),
            last_words: Duration::from_secs(2),
            retry: Duration::from_secs(10),
            networks: Duration::from_secs(10),
            room: Duration::from_secs(2),
            sizes: Duration::from_secs(30),
            seen: Duration::from_secs(60),
        }
    }
}

type Keeping = dyn Fn() -> io::Result<(Arc<dyn Keeper>, String)> + Send + Sync;
type Interfaces = dyn Fn() -> io::Result<Vec<net::Interface>> + Send + Sync;
type Room = dyn Fn() -> Option<Space> + Send + Sync;

/// What it asks of the computer it runs on.
pub struct System {
    /// What keeps the key, and which computer this is. Blocking.
    pub keeper: Box<Keeping>,
    pub interfaces: Box<Interfaces>,
    /// `None` where the engine looks at the disk itself.
    pub room: Box<Room>,
    /// The name of this computer.
    pub name: String,
    pub times: Times,
}

impl System {
    pub fn of(paths: &Paths) -> Self {
        let keys = paths.clone();
        Self {
            keeper: Box::new(move || Ok((keep::keeper(&keys)?, keep::computer()?))),
            interfaces: Box::new(net::interfaces),
            room: room_of(paths),
            name: net::host_name(),
            times: Times::default(),
        }
    }
}

/// The disk that the builders' is on. The engine on Linux looks at it itself.
fn room_of(paths: &Paths) -> Box<Room> {
    #[cfg(target_os = "macos")]
    {
        let disk = paths.data_dir.clone();
        Box::new(move || {
            let disk = rustix::fs::statvfs(&disk).ok()?;
            Some(Space {
                free: disk.f_bavail.checked_mul(disk.f_frsize)?,
                total: disk.f_blocks.checked_mul(disk.f_frsize)?,
            })
        })
    }
    #[cfg(windows)]
    {
        let disk = paths.wsl_dir();
        Box::new(move || {
            let (free, total) = hidecore_platform::space(&disk)?;
            Some(Space { free, total })
        })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = paths;
        Box::new(|| None)
    }
}

/// What the engine has, of which the builders may take half unless the settings say.
#[derive(Clone, Copy, Debug)]
pub struct EngineSize {
    pub processors: u32,
    pub memory: u64,
}

fn limits(config: &BuildsConfig, engine: EngineSize) -> Limits {
    Limits {
        processors: config.processors.unwrap_or(engine.processors / 2).max(1),
        memory: config.memory.map_or(engine.memory / 2, |size| size.0),
        disk: config.disk.0,
    }
}

#[derive(Default)]
struct State {
    for_others: bool,
    on_others: bool,
    trouble: Option<String>,
    on_trouble: Option<String>,
    addresses: Vec<String>,
    note: Option<String>,
    /// As the pairs have it.
    list: List,
    /// The connections of each guest, by a number of each and where it is from.
    connections: HashMap<Id, Vec<(u64, IpAddr)>>,
    numbers: u64,
    /// When the last connection ended.
    last_ended: Option<Instant>,
    seen: BTreeMap<Id, u64>,
    unwritten: bool,
    /// What the engine said of each builder: its size, and why it was ended.
    builders: HashMap<Id, (Option<u64>, Option<String>)>,
    /// The builders were stopped for want of room.
    stopped_for_room: bool,
}

impl State {
    fn now(&self) -> Now {
        let guests = self.list.guests.iter().map(|guest| {
            let id = id(&guest.key);
            let connections = self.connections.get(&id).map_or(&[][..], Vec::as_slice);
            let (size, trouble) = self.builders.get(&id).cloned().unwrap_or_default();
            Guest {
                name: guest.name.clone(),
                private_networks: guest.rights.private_networks,
                builds: !connections.is_empty(),
                from: connections.last().map(|(_, from)| *from),
                last_here: self.seen.get(&id).copied(),
                size,
                trouble,
                id,
            }
        });
        Now {
            for_others: ForOthers {
                on: self.for_others,
                trouble: self.trouble.clone(),
                addresses: self.addresses.clone(),
                computers: guests.collect(),
            },
            on_others: OnOthers {
                on: self.on_others,
                trouble: self.on_trouble.clone(),
                builds_go: None,
                computers: on_others::computers(&self.list),
            },
            note: self.note.clone(),
        }
    }
}

pub struct Peers<B: Backend> {
    engine: Arc<Engine<B>>,
    paths: Paths,
    system: System,
    /// Where all that asks the engine runs: not on the runtime of the port.
    main: Handle,
    /// As at the start of the daemon.
    builds: BuildsConfig,
    size: EngineSize,
    pairs: tokio::sync::Mutex<Option<(Arc<Pairs>, String)>>,
    state: Mutex<State>,
    now: watch::Sender<Now>,
    /// Switches, removals and what else changes the port, one after another.
    turn: tokio::sync::Mutex<()>,
    /// How often it was to be turned off: what turns it on takes minutes.
    offs: watch::Sender<u32>,
    door: tokio::sync::Mutex<Option<for_others::Listening>>,
    /// Deleting what is left of builders, one after another.
    leftover: tokio::sync::Mutex<()>,
    /// Getting BuildKit for a build, one at a time.
    preparing: tokio::sync::Mutex<()>,
    page_open: AtomicBool,
    /// The page of the sender's side while it is open.
    calling: Mutex<Option<hidecore_peers::page::Page>>,
}

impl<B: Backend> Peers<B> {
    pub fn new(
        engine: Arc<Engine<B>>,
        paths: Paths,
        builds: BuildsConfig,
        size: EngineSize,
        system: System,
    ) -> Arc<Self> {
        let state = State {
            for_others: builds.for_others,
            on_others: builds.on_others,
            ..State::default()
        };
        let now = watch::Sender::new(state.now());
        Arc::new(Self {
            engine,
            paths,
            system,
            main: Handle::current(),
            builds,
            size,
            pairs: Default::default(),
            state: Mutex::new(state),
            now,
            turn: Default::default(),
            offs: watch::Sender::default(),
            door: Default::default(),
            leftover: Default::default(),
            preparing: Default::default(),
            page_open: AtomicBool::new(false),
            calling: Default::default(),
        })
    }

    /// Does as the settings say, and keeps at it for as long as the daemon runs.
    pub fn start(self: &Arc<Self>) {
        tokio::spawn(self.clone().keep_listening());
        tokio::spawn(self.clone().keep_clearing());
        tokio::spawn(self.clone().watch_room());
        tokio::spawn(self.clone().keep_seen());
    }

    /// For the end of the daemon.
    pub async fn end(&self) {
        if let Some(door) = self.door.lock().await.take() {
            door.close().await;
        }
        self.write_seen().await;
    }

    /// How it all is, and each change of it.
    pub fn now(&self) -> watch::Receiver<Now> {
        self.now.subscribe()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the state, and tells whoever watches if that made a difference.
    fn change<R>(&self, change: impl FnOnce(&mut State) -> R) -> R {
        let mut state = self.state();
        let result = change(&mut state);
        let now = state.now();
        self.now.send_if_modified(|current| {
            let changed = *current != now;
            *current = now;
            changed
        });
        result
    }

    /// The pairs, with the computer's name for the keeper. Opened when first needed: with both
    /// switches off no key is made or looked for.
    async fn pairs(self: &Arc<Self>) -> io::Result<(Arc<Pairs>, String)> {
        let mut slot = self.pairs.lock().await;
        if let Some(pairs) = &*slot {
            return Ok(pairs.clone());
        }
        let me = self.clone();
        let (pairs, computer, opened, seen) = blocking(move || {
            let folder = me.paths.peers_dir();
            hidecore_platform::files::private_folder(&folder)?;
            let (keeper, computer) = (me.system.keeper)()?;
            let (pairs, opened) = Pairs::open(keeper, &folder.join("pairs.json"), &computer)?;
            let seen = read_seen(&folder.join(SEEN));
            Ok((Arc::new(pairs), computer, opened, seen))
        })
        .await?;
        let note = match opened {
            Opened::AsBefore | Opened::New => None,
            Opened::Copied => Some(
                "This computer was set up from a copy of another, so it has a new key: pair your \
                 computers again.",
            ),
            Opened::NotOurs => Some(
                "The list of paired computers did not count any more and is empty: pair your \
                 computers again.",
            ),
        };
        let list = pairs.list();
        self.change(|state| {
            state.note = note.map(str::to_owned).or(state.note.take());
            state.list = list;
            state.seen = seen;
        });
        Ok(slot.insert((pairs, computer)).clone())
    }

    /// The list of pairs, as it is now.
    async fn reread(&self, pairs: &Arc<Pairs>) {
        let pairs = pairs.clone();
        match blocking(move || Ok(pairs.list())).await {
            Ok(list) => self.change(|state| state.list = list),
            Err(error) => log!("computers: {error}"),
        }
    }

    /// Runs on the daemon's runtime, where the engine is at home.
    async fn on_main<T: Send + 'static>(
        &self,
        work: impl Future<Output = io::Result<T>> + Send + 'static,
    ) -> io::Result<T> {
        self.main.spawn(work).await.map_err(io::Error::other)?
    }

    /// The limits as the settings have them now, or had at the start.
    async fn limits(self: &Arc<Self>) -> Limits {
        let paths = self.paths.clone();
        let read = blocking(move || config::read(&paths).map_err(io::Error::other)).await;
        let builds = read.map_or_else(|_| self.builds.clone(), |config| config.builds);
        limits(&builds, self.size)
    }

    /// Whether a builder may run just now, as far as the connections tell. One ends a few
    /// minutes after its last.
    fn builder_runs(&self) -> bool {
        let state = self.state();
        !state.connections.is_empty()
            || state
                .last_ended
                .is_some_and(|ended| ended.elapsed() < Duration::from_secs(6 * 60))
    }

    /// Why nothing is built here, if this computer's disk is nearly full.
    async fn no_room(self: &Arc<Self>) -> Option<&'static str> {
        let me = self.clone();
        let space = blocking(move || Ok((me.system.room)())).await.ok()??;
        space.is_little().then_some(
            "This computer's disk is almost full: nothing is built here until there is room again.",
        )
    }

    /// Stops the builders while the disk is nearly full.
    async fn watch_room(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.system.times.room).await;
            if !self.builder_runs() {
                self.state().stopped_for_room = false;
                continue;
            }
            let little = self.no_room().await.is_some();
            let was = std::mem::replace(&mut self.state().stopped_for_room, little);
            if little && !was {
                log!("computers: the disk is almost full, stopping the builders");
                let ids = self.guests();
                if let Err(error) = self.stop_builders(ids).await {
                    log!("computers: {error}");
                    self.state().stopped_for_room = false;
                }
            }
        }
    }

    fn guests(&self) -> Vec<Id> {
        let state = self.state();
        state
            .list
            .guests
            .iter()
            .map(|guest| id(&guest.key))
            .collect()
    }

    /// Ends these builders, if the engine is up.
    async fn stop_builders(self: &Arc<Self>, ids: Vec<Id>) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let engine = self.engine.clone();
        self.on_main(async move {
            let Some(stream) = engine.connect_up(AGENT_PORT).await? else {
                return Ok(());
            };
            let mut agent = Agent::greet(stream).await?;
            for whose in ids {
                done(agent.ask(&HostMessage::StopBuilder { whose }).await?)?;
            }
            Ok(())
        })
        .await
    }

    /// Has these builders deleted, at once if the engine is up, and else the next time it runs.
    /// The engine is never started for it.
    async fn delete_builders(self: &Arc<Self>, ids: Vec<Id>) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        {
            let _one = self.leftover.lock().await;
            let file = self.leftover_file();
            let all = ids.clone();
            blocking(move || {
                let mut left = read_leftover(&file)?;
                left.extend(all);
                write_leftover(&file, &left)
            })
            .await?;
        }
        self.change(|state| {
            for id in &ids {
                state.builders.remove(id);
            }
        });
        let me = self.clone();
        self.on_main(async move { me.clear_leftover(false).await })
            .await
    }

    fn leftover_file(&self) -> PathBuf {
        self.paths.peers_dir().join("leftover.json")
    }

    /// Deletes what is left of builders that are not to be. `start`: the engine is about to run
    /// for a build anyway.
    async fn clear_leftover(self: &Arc<Self>, start: bool) -> io::Result<()> {
        let _one = self.leftover.lock().await;
        let file = self.leftover_file();
        let read = file.clone();
        let mut left = blocking(move || read_leftover(&read)).await?;
        if left.is_empty() {
            return Ok(());
        }
        let stream = if start {
            Some(self.engine.connect(AGENT_PORT).await?)
        } else {
            self.engine.connect_up(AGENT_PORT).await?
        };
        let Some(stream) = stream else { return Ok(()) };
        let mut agent = Agent::greet(stream).await?;
        for whose in left.clone() {
            let delete = HostMessage::DeleteBuilder {
                whose: whose.clone(),
            };
            done(agent.ask(&delete).await?)?;
            left.remove(&whose);
            let (file, left) = (file.clone(), left.clone());
            blocking(move || write_leftover(&file, &left)).await?;
        }
        Ok(())
    }

    /// Deletes what is left whenever the engine runs.
    async fn keep_clearing(self: Arc<Self>) {
        let mut state = self.engine.state();
        loop {
            let runs = state.wait_for(|state| *state == EngineState::Running).await;
            if runs.map(drop).is_err() {
                return;
            }
            {
                let _activity = self.engine.activity();
                if let Err(error) = self.clear_leftover(false).await {
                    log!("computers: deleting a builder: {error}");
                }
            }
            let stopped = state.wait_for(|state| *state == EngineState::Stopped).await;
            if stopped.map(drop).is_err() {
                return;
            }
        }
    }

    /// Sees to it that BuildKit is here, and that no builder is left that is not to be, before a
    /// build goes to one.
    async fn ready(self: Arc<Self>) -> io::Result<()> {
        // One that cannot be deleted now keeps nobody else from building.
        if let Err(error) = self.clear_leftover(true).await {
            log!("computers: deleting a builder: {error}");
        }
        let _one = self.preparing.lock().await;
        let mut agent = Agent::greet(self.engine.connect(AGENT_PORT).await?).await?;
        agent.send(&HostMessage::Builders).await?;
        match agent.next().await? {
            AgentMessage::Builders(builders) if builders.ready => Ok(()),
            AgentMessage::Builders(_) => self.prepare(|_| {}).await,
            AgentMessage::Error { message } => Err(io::Error::other(message)),
            _ => Err(io::Error::other("an unexpected answer")),
        }
    }

    /// Has the engine get BuildKit, and tells how that goes. Dropped, it is given up.
    async fn prepare(&self, mut tell: impl FnMut(Progress)) -> io::Result<()> {
        let mut guest = self.engine.connect(STREAM_PORT).await?;
        let target = encode(&StreamTarget::PrepareBuilders).map_err(io::Error::other)?;
        guest.write_all(&target).await?;
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        loop {
            while let Some(progress) = decoder.next_message().map_err(io::Error::other)? {
                match progress {
                    Progress::Done => return Ok(()),
                    Progress::Failed { message } => return Err(io::Error::other(message)),
                    progress => tell(progress),
                }
            }
            match guest.read(&mut buffer).await? {
                0 => return Err(io::Error::other("the engine stopped")),
                read => decoder.push(&buffer[..read]),
            }
        }
    }

    /// Asks the engine what the builders take and how they are, if it runs.
    async fn look_at_builders(self: &Arc<Self>) -> io::Result<()> {
        if self.state().list.guests.is_empty() {
            return Ok(());
        }
        let Some(stream) = self.engine.connect_running(AGENT_PORT).await? else {
            return Ok(());
        };
        let mut agent = Agent::greet(stream).await?;
        agent.send(&HostMessage::Builders).await?;
        let AgentMessage::Builders(builders) = agent.next().await? else {
            return Err(io::Error::other("an unexpected answer"));
        };
        self.change(|state| {
            state.builders = builders
                .builders
                .into_iter()
                .map(|one| (one.whose, (one.size, one.trouble)))
                .collect();
        });
        Ok(())
    }

    /// Writes down whether a switch is on, and does as it says already.
    async fn remember(&self, side: Side, on: bool) -> io::Result<()> {
        let was = {
            let state = self.state();
            match side {
                Side::ForOthers => state.for_others,
                Side::OnOthers => state.on_others,
            }
        };
        if was != on {
            let paths = self.paths.clone();
            let on = on.then_some(true);
            let change = match side {
                Side::ForOthers => config::Change::BuildsForOthers(on),
                Side::OnOthers => config::Change::BuildsOnOthers(on),
            };
            let (before, now) = blocking(move || {
                let (_, before) = config::check(&paths)?;
                config::change(&paths, &change).map_err(io::Error::other)?;
                let (_, now) = config::check(&paths)?;
                Ok((before, now))
            })
            .await?;
            self.engine.config_is_now(&before, now);
        }
        self.change(|state| match side {
            Side::ForOthers => state.for_others = on,
            Side::OnOthers => state.on_others = on,
        });
        Ok(())
    }

    /// Turns "Build for other computers" on: BuildKit first, then the port, then the setting.
    /// Off as before if one of them fails. Given up while BuildKit comes, nothing changed.
    pub async fn turn_on_for_others(
        self: &Arc<Self>,
        mut tell: impl FnMut(Progress),
    ) -> io::Result<()> {
        let _activity = self.engine.activity();
        let offs = *self.offs.borrow();
        self.pairs().await?;
        self.prepare(&mut tell).await?;
        // Not given up halfway, whoever leaves.
        let me = self.clone();
        self.on_main(async move { me.switch_for_others_on(offs).await })
            .await
    }

    async fn switch_for_others_on(self: &Arc<Self>, offs: u32) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        if *self.offs.borrow() != offs {
            return Err(io::Error::other("it was turned off meanwhile"));
        }
        let was = self.state().for_others;
        let turned = async {
            self.open_door().await?;
            self.remember(Side::ForOthers, true).await
        };
        let turned = turned.await;
        if turned.is_err() && !was {
            self.close_door().await;
        }
        turned
    }

    pub async fn turn_on_on_others(self: &Arc<Self>) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        self.pairs().await?;
        self.remember(Side::OnOthers, true).await
    }

    /// Closes the port and every connection at once, or the sender's side. The pairs stay.
    pub async fn turn_off(self: &Arc<Self>, side: Side) -> io::Result<()> {
        if side == Side::ForOthers {
            self.offs.send_modify(|offs| *offs = offs.wrapping_add(1));
        }
        let _turn = self.turn.lock().await;
        // First: whatever goes wrong after it, it does not come back.
        let remembered = self.remember(side, false).await;
        match side {
            Side::ForOthers => {
                self.close_door().await;
                self.change(|state| {
                    state.for_others = false;
                    state.trouble = None;
                });
                self.stop_builders(self.guests()).await?;
            }
            Side::OnOthers => {
                self.change(|state| {
                    state.on_others = false;
                    state.on_trouble = None;
                });
                let page = self.calling.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(page) = &*page {
                    page.close();
                }
            }
        }
        remembered
    }

    /// Takes a computer out of both lists. The door refuses it first, and its builder goes after.
    pub async fn remove(self: &Arc<Self>, which: Id) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        let (pairs, _) = self.pairs().await?;
        let list = self.state().list.clone();
        let guest = list.guests.iter().map(|guest| guest.key);
        let builder = list.builders.iter().map(|builder| builder.key);
        let is_guest = guest.clone().any(|key| id(&key) == which);
        let key = guest.chain(builder).find(|key| id(key) == which);
        let key = key.ok_or_else(no_such)?;
        let removing = pairs.clone();
        let removed = blocking(move || removing.remove(&key)).await;
        self.reread(&pairs).await;
        if is_guest {
            self.wait_until_gone(&which).await;
            self.change(|state| {
                state.seen.remove(&which);
                state.unwritten = true;
            });
            if let Err(error) = self.stop_builders(vec![which.clone()]).await {
                log!("computers: {error}");
            }
            self.delete_builders(vec![which]).await?;
        }
        removed.map_err(|error| {
            io::Error::other(format!(
                "it is removed, but that could not be written down, so it is back after a new \
                 start: {error}"
            ))
        })
    }

    /// Until no connection of it is left, or it takes too long to matter.
    async fn wait_until_gone(&self, which: &Id) {
        let began = Instant::now();
        while self.state().connections.contains_key(which) && began.elapsed().as_secs() < 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Throws away what the builders for others keep, and keeps the pairs.
    pub async fn empty(self: &Arc<Self>, which: Option<Id>) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        self.pairs().await?;
        let mut ids = self.guests();
        if let Some(which) = which {
            ids.retain(|id| *id == which);
            if ids.is_empty() {
                return Err(no_such());
            }
        }
        self.delete_builders(ids).await
    }

    /// Whether builds of this computer reach private networks.
    pub async fn private_networks(self: &Arc<Self>, which: Id, reach: bool) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        let (pairs, _) = self.pairs().await?;
        let list = self.state().list.clone();
        let guest = list.guests.iter().find(|guest| id(&guest.key) == which);
        let guest = guest.ok_or_else(no_such)?;
        let (key, rights) = (
            guest.key,
            Rights {
                may: guest.rights.may,
                private_networks: reach,
            },
        );
        let giving = pairs.clone();
        let given = blocking(move || giving.give(&key, rights)).await;
        self.reread(&pairs).await;
        given
    }

    /// A new key for this computer: all pairs are gone with the old one.
    pub async fn new_key(self: &Arc<Self>) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        let (pairs, computer) = self.pairs().await?;
        let guests = self.guests();
        self.close_door().await;
        let renewing = pairs.clone();
        let renewed = blocking(move || renewing.renew(&computer)).await;
        self.reread(&pairs).await;
        self.change(|state| {
            state.seen.clear();
            state.unwritten = true;
        });
        if let Err(error) = self.stop_builders(guests.clone()).await {
            log!("computers: {error}");
        }
        self.delete_builders(guests).await?;
        if self.state().for_others {
            self.open_door().await?;
        }
        renewed
    }

    /// Writes down when each guest was last here, at most this often.
    async fn keep_seen(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.system.times.seen).await;
            self.write_seen().await;
        }
    }

    async fn write_seen(&self) {
        let seen = {
            let mut state = self.state();
            if !std::mem::take(&mut state.unwritten) {
                return;
            }
            state.seen.clone()
        };
        let file = self.paths.peers_dir().join(SEEN);
        let written = blocking(move || {
            let text = serde_json::to_string(&seen)?;
            config::save(&file, &text)
        })
        .await;
        if let Err(error) = written {
            log!("computers: {error}");
        }
    }
}

/// When each guest was last here, by its id. It is no secret, and not signed.
const SEEN: &str = "seen.json";

fn read_seen(file: &std::path::Path) -> BTreeMap<Id, u64> {
    let read = std::fs::read(file).ok();
    read.and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn read_leftover(file: &std::path::Path) -> io::Result<BTreeSet<Id>> {
    match std::fs::read(file) {
        Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

fn write_leftover(file: &std::path::Path, left: &BTreeSet<Id>) -> io::Result<()> {
    if left.is_empty() {
        return hidecore_client::kubernetes::remove_file(file);
    }
    if let Some(folder) = file.parent() {
        hidecore_platform::files::private_folder(folder)?;
    }
    config::save(file, &serde_json::to_string(left)?)
}

fn seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn done(reply: AgentMessage) -> io::Result<()> {
    match reply {
        AgentMessage::Done => Ok(()),
        _ => Err(io::Error::other("an unexpected answer")),
    }
}

fn no_such() -> io::Error {
    io::Error::other("no computer that is paired has this id")
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
