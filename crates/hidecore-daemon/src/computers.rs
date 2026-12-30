//! Whole computers (ADR 0042), each in a program of its own that has its window. That
//! program outlives the daemon: an update of hideCore must not turn a computer off. So the
//! daemon finds those that run by their sockets, and starts the others.

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hidecore_core::computer::{
    self, Choices, Computer, ENDED, Ended, INSTALLER, Kept, NewComputer, Now, Order, SETTINGS,
    STEPS,
};
use hidecore_core::machine::{Progress, check_name};
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_platform::ipc::{self, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

/// The longest that its program may take until it listens.
const APPEARS: Duration = Duration::from_secs(20);

/// Starts the program for the computer of a name.
type Launch = Box<dyn Fn(&str) -> io::Result<()> + Send + Sync>;

/// Brings a system's installer to a file, tells how many bytes of how many came, and ends once
/// it is given up.
pub trait Get:
    FnOnce(&Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> io::Result<()> + Send + 'static
{
}

impl<T> Get for T where
    T: FnOnce(&Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> io::Result<()> + Send + 'static
{
}

/// Room that a new one needs beside its installer: its system, and some to begin with.
#[cfg(unix)]
const ROOM: u64 = 8 << 30;

/// What brings hideOS's installer to this computer, if there is one for it. `data` is a folder on
/// the disk that it goes to.
#[cfg(unix)]
pub fn installer(data: &Path) -> Option<impl Get> {
    use hidecore_client::migrate::free_space;
    use hidecore_update::image;

    let (feed, data) = (computer::feed()?, data.to_owned());
    Some(
        move |file: &Path, given_up: &AtomicBool, tell: &mut dyn FnMut(u64, u64)| {
            // What it could not be started with later is told before all of it is here.
            #[cfg(target_os = "linux")]
            hidecore_core::qemu::find().map_err(|lacks| io::Error::other(lacks.to_string()))?;
            let found = image::published(&feed)?;
            if found.architecture != std::env::consts::ARCH {
                let error = format!("it is only there for {}", found.architecture);
                return Err(io::Error::other(error));
            }
            let needs = found.image.size.saturating_add(ROOM);
            if let Some(free) = free_space(&data).filter(|free| *free < needs) {
                return Err(io::Error::other(format!(
                    "it needs {} GB of free space on this computer, which has {}",
                    needs.div_ceil(1 << 30),
                    free >> 30
                )));
            }
            log!("getting hideOS {}", found.version);
            let mut last = 0;
            image::fetch(&found.image, &feed, file, given_up, &mut |done| {
                // Each 4 MB, not each piece.
                if done == found.image.packed || done - last >= 4 << 20 {
                    last = done;
                    tell(done, found.image.packed);
                }
            })
        },
    )
}

/// What brings a system's installer to a file.
#[cfg(windows)]
type Installer = fn(&Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> io::Result<()>;

#[cfg(windows)]
pub fn installer(_data: &Path) -> Option<Installer> {
    None
}

pub struct Computers {
    paths: Paths,
    launch: Launch,
    all: watch::Sender<Vec<Computer>>,
    /// The names of those that are being made.
    making: Mutex<HashSet<String>>,
    /// To the programs that run.
    orders: Mutex<HashMap<String, mpsc::UnboundedSender<Order>>>,
}

impl Computers {
    /// Those there are.
    pub async fn find(paths: Paths) -> Arc<Self> {
        let home = paths.expand("~");
        Self::with(paths, Box::new(move |name| launch(&home, name))).await
    }

    async fn with(paths: Paths, launch: Launch) -> Arc<Self> {
        clear(&paths.computers_dir());
        let this = Arc::new(Self {
            all: watch::Sender::new(look(&paths.computers_dir())),
            paths,
            launch,
            making: Mutex::default(),
            orders: Mutex::default(),
        });
        let names = this.all.borrow().clone().into_iter().map(|one| one.name);
        for name in names.collect::<Vec<_>>() {
            if let Ok(stream) = ipc::connect(&this.paths.computer_socket(&name)).await {
                this.follow(&name, stream);
            }
        }
        this
    }

    pub fn all(&self) -> watch::Receiver<Vec<Computer>> {
        self.all.subscribe()
    }

    fn change(&self, name: &str, what: impl FnOnce(&mut Computer)) {
        self.all.send_if_modified(|all| {
            let Some(one) = all.iter_mut().find(|one| one.name == name) else {
                return false;
            };
            let before = one.clone();
            what(one);
            *one != before
        });
    }

    fn get(&self, name: &str) -> io::Result<Computer> {
        let all = self.all.borrow();
        let one = all.iter().find(|one| one.name == name);
        one.cloned()
            .ok_or_else(|| io::Error::other(format!("no computer is called {name}")))
    }

    /// Whether one is called `name`, or will be.
    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_ok() || self.making().contains(name)
    }

    fn making(&self) -> MutexGuard<'_, HashSet<String>> {
        self.making.lock().expect("never poisoned")
    }

    /// Makes one: `get` brings the installer of its system to a file, and the system is
    /// installed then. It is off at the end. Nothing is left of one that fails, or that
    /// `given_up` says nobody wants any more.
    pub async fn make(
        self: &Arc<Self>,
        new: NewComputer,
        get: impl Get,
        given_up: Arc<AtomicBool>,
        tell: mpsc::UnboundedSender<Progress>,
    ) -> io::Result<()> {
        let NewComputer { name, kept } = new;
        check_name(&name).map_err(io::Error::other)?;
        let taken = || io::Error::other(format!("a machine called {name} exists already"));
        if self.get(&name).is_ok() || !self.making().insert(name.clone()) {
            return Err(taken());
        }
        let folder = self.paths.computers_dir().join(format!(".{name}{NEW}"));
        let made = async {
            step(&tell, STEPS[0]);
            let (into, quits, tells) = (folder.clone(), given_up.clone(), tell.clone());
            let text = serde_json::to_vec(&kept)?;
            let got = tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&into)?;
                get(&into.join(INSTALLER), &quits, &mut |done, total| {
                    let _ = tells.send(Progress::Bytes { done, total });
                })?;
                std::fs::write(into.join(SETTINGS), text)
            });
            got.await.map_err(io::Error::other)??;
            std::fs::rename(&folder, self.paths.computer(&name))?;
            self.all.send_modify(|all| {
                all.push(Computer {
                    name: name.clone(),
                    kept,
                    now: None,
                    error: None,
                });
                all.sort_by(|one, other| one.name.cmp(&other.name));
            });
            step(&tell, STEPS[1]);
            let installed = self.install(&name, &given_up, &tell).await;
            if installed.is_err()
                && let Err(error) = self.delete(&name)
            {
                log!("computer {name}, which was not installed, stays: {error}");
            }
            installed
        }
        .await;
        let _ = std::fs::remove_dir_all(&folder);
        self.making().remove(&name);
        made
    }

    /// Has the one that has its installer run it, until it is off again.
    async fn install(
        self: &Arc<Self>,
        name: &str,
        given_up: &AtomicBool,
        tell: &mpsc::UnboundedSender<Progress>,
    ) -> io::Result<()> {
        self.start(name).await?;
        let (mut told, mut is_cut) = (None, false);
        loop {
            let one = self.get(name)?;
            let given_up = given_up.load(Ordering::Relaxed);
            let Some(now) = one.now else {
                return match one.error {
                    _ if given_up => Err(ErrorKind::Interrupted.into()),
                    Some(error) => Err(io::Error::other(error)),
                    None => Ok(()),
                };
            };
            if now.installing != told {
                told = now.installing;
                let _ = tell.send(Progress::Doing {
                    text: String::new(),
                    done: told.unwrap_or(0).into(),
                    total: 100,
                });
            }
            if given_up && !is_cut {
                is_cut = self.order(name, Order::Cut).await.is_ok();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Does what the user wants of one. One that is off is started to be shown.
    pub async fn order(self: &Arc<Self>, name: &str, order: Order) -> io::Result<()> {
        if self.get(name)?.now.is_none() {
            return match order {
                Order::Show => self.start(name).await,
                Order::Hide | Order::TurnOff | Order::Cut => Ok(()),
            };
        }
        let orders = self.orders.lock().expect("never poisoned");
        match orders.get(name).map(|to| to.send(order)) {
            Some(Ok(())) => {
                if order == Order::TurnOff {
                    // It says so itself in a moment. Who starts it right after has to know now.
                    self.change(name, |one| {
                        if let Some(now) = &mut one.now {
                            (now.leaving, now.stays_on) = (true, false);
                        }
                    });
                }
                Ok(())
            }
            // It starts, and its window comes by itself.
            None if order == Order::Show => Ok(()),
            _ => Err(io::Error::other(format!(
                "{name} is not ready for that yet"
            ))),
        }
    }

    /// Starts one that is off, and hears from it.
    async fn start(self: &Arc<Self>, name: &str) -> io::Result<()> {
        // Two that ask at once start one.
        let mut begins = false;
        self.change(name, |one| {
            begins = one.now.is_none();
            if begins {
                (one.now, one.error) = (Some(Now::default()), None);
            }
        });
        if !begins {
            return Ok(());
        }
        let started = self.appear(name).await;
        match started {
            Ok(stream) => {
                self.follow(name, stream);
                Ok(())
            }
            Err(error) => {
                self.change(name, |one| {
                    (one.now, one.error) = (None, Some(error.to_string()));
                });
                Err(error)
            }
        }
    }

    /// Starts its program and waits until it listens.
    async fn appear(&self, name: &str) -> io::Result<Stream> {
        let socket = self.paths.computer_socket(name);
        // One that took too long the last time may be there by now.
        if let Ok(stream) = ipc::connect(&socket).await {
            return Ok(stream);
        }
        drop(computer::lock(&self.paths.computer(name))?);
        let ended = self.paths.computer(name).join(ENDED);
        match std::fs::remove_file(&ended) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        (self.launch)(name)?;
        let begun = Instant::now();
        loop {
            if let Ok(stream) = ipc::connect(&socket).await {
                return Ok(stream);
            }
            if ended.exists() {
                let why = how_it_ended(&ended).unwrap_or_else(|| "it ended at once".to_owned());
                return Err(io::Error::other(why));
            }
            if begun.elapsed() > APPEARS {
                return Err(io::Error::other(if cfg!(target_os = "macos") {
                    "it does not start. macOS may be waiting for an answer on the screen"
                } else {
                    "it does not start"
                }));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Hears from the one that runs until it ends.
    fn follow(self: &Arc<Self>, name: &str, stream: Stream) {
        let (tell, orders) = mpsc::unbounded_channel();
        self.orders
            .lock()
            .expect("never poisoned")
            .insert(name.to_owned(), tell);
        self.change(name, |one| {
            one.now.get_or_insert_default();
        });
        let (this, name) = (self.clone(), name.to_owned());
        tokio::spawn(async move {
            let heard = this.hear(&name, stream, orders).await;
            let file = this.paths.computer(&name).join(ENDED);
            let error = how_it_ended(&file);
            match (&heard, &error) {
                (_, Some(error)) => log!("computer {name}: {error}"),
                (Err(error), None) => log!("computer {name}: off, {error}"),
                (Ok(()), None) => log!("computer {name}: off"),
            }
            this.orders.lock().expect("never poisoned").remove(&name);
            this.change(&name, |one| (one.now, one.error) = (None, error));
        });
    }

    async fn hear(
        &self,
        name: &str,
        mut stream: Stream,
        mut orders: mpsc::UnboundedReceiver<Order>,
    ) -> io::Result<()> {
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 1024];
        loop {
            tokio::select! {
                read = stream.read(&mut buffer) => match read? {
                    0 => return Ok(()),
                    read => decoder.push(&buffer[..read]),
                },
                Some(order) = orders.recv() => {
                    let frame = encode(&order).map_err(io::Error::other)?;
                    stream.write_all(&frame).await?;
                }
            }
            while let Some(now) = decoder.next_message::<Now>().map_err(io::Error::other)? {
                self.change(name, |one| one.now = Some(now));
            }
        }
    }

    /// Writes down what was chosen. It counts from the next start.
    pub fn set(&self, name: &str, choices: Choices) -> io::Result<()> {
        let kept = Kept {
            choices,
            ..self.get(name)?.kept
        };
        let file = self.paths.computer(name).join(SETTINGS);
        let new = file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec(&kept)?)?;
        std::fs::rename(&new, &file)?;
        self.change(name, |one| one.kept = kept);
        Ok(())
    }

    /// Deletes one that is off, with its disk.
    pub fn delete(&self, name: &str) -> io::Result<()> {
        if self.get(name)?.now.is_some() {
            return Err(io::Error::other(format!("{name} is on: turn it off first")));
        }
        let folder = self.paths.computer(name);
        // Its program may be there and not have said so.
        let _lock = computer::lock(&folder)?;
        std::fs::remove_dir_all(folder)?;
        self.all
            .send_modify(|all| all.retain(|one| one.name != name));
        Ok(())
    }
}

/// What the folder of one that is being made ends with. It begins with a dot.
const NEW: &str = ".new";

fn step(tell: &mpsc::UnboundedSender<Progress>, text: &str) {
    let text = text.to_owned();
    let _ = tell.send(Progress::Step { text });
}

/// Deletes what is left of those that were being made when the daemon ended.
fn clear(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let is_half =
            (name.to_str()).is_some_and(|name| name.starts_with('.') && name.ends_with(NEW));
        if is_half && let Err(error) = std::fs::remove_dir_all(entry.path()) {
            log!("{}: {error}", entry.path().display());
        }
    }
}

/// Those that have a folder in `folder`.
fn look(folder: &Path) -> Vec<Computer> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut all: Vec<_> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            check_name(&name).ok()?;
            match computer::read(&entry.path()) {
                Ok(kept) => Some(Computer {
                    name,
                    kept,
                    now: None,
                    error: None,
                }),
                Err(error) => {
                    log!("computer {name}: {error}");
                    None
                }
            }
        })
        .collect();
    all.sort_by(|one, other| one.name.cmp(&other.name));
    all
}

/// What its program left behind, if it was not a power-off.
fn how_it_ended(file: &Path) -> Option<String> {
    let ended = std::fs::read(file)
        .ok()
        .and_then(|text| serde_json::from_slice::<Ended>(&text).ok());
    match ended {
        Some(ended) => ended.error,
        // It writes that whenever it can.
        None => Some("it ended without a word".to_owned()),
    }
}

/// Where an app inside of hideCore's has its program.
pub fn program_of(app: &str, program: &str) -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let here = exe.parent().unwrap_or(Path::new("/"));
    let inside = here.join(format!("../Helpers/{app}.app/Contents/MacOS/{program}"));
    // Of a build that is in no app, beside this one.
    Ok(inside.canonicalize().unwrap_or_else(|_| here.join(program)))
}

/// Starts the program, which the daemon's own service must not take along when it ends.
#[cfg(target_os = "linux")]
fn launch(home: &Path, name: &str) -> io::Result<()> {
    use hidecore_core::service::Manager;

    let program = program_of("hideCore Computer", "hidecore-computer")?;
    let args = [name.as_ref(), "--home".as_ref(), home.as_os_str()];
    let unit = format!("hidecore-computer-{name}");
    Manager::current().start_beside(&unit, &program, &args, LEAVES)
}

/// How long a computer may take to turn off when the session ends: as long as its program
/// waits, and a little more.
#[cfg(target_os = "linux")]
const LEAVES: Duration = Duration::from_secs(100);

/// Starts the program, an app of its own inside of hideCore's. Not through `open`: macOS would
/// then take it for another app than hideCore, and ask the user again for each folder.
#[cfg(not(target_os = "linux"))]
fn launch(home: &Path, name: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};

    let mut command = Command::new(program_of("hideCore Computer", "hidecore-computer")?);
    command.arg(name).arg("--home").arg(home);
    // launchd ends what is in the daemon's own group together with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.stdin(Stdio::null()).spawn()?;
    // Whoever started it has to take note of its end.
    std::thread::spawn(move || child.wait());
    Ok(())
}

// Their sockets are in a folder, which Windows has none in, nor any whole computer.
#[cfg(all(test, unix))]
mod tests {
    use hidecore_platform::ipc::Listener;

    use super::*;

    fn paths(home: &Path) -> Paths {
        let paths = Paths::for_home(home);
        let folder = paths.computer("work");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        let kept = Kept {
            system: "hideos".into(),
            edition: "workstation".into(),
            choices: Choices {
                cpus: 2,
                memory: 2 << 30,
                sharp: false,
            },
        };
        std::fs::write(folder.join(SETTINGS), serde_json::to_vec(&kept).unwrap()).unwrap();
        // Of an earlier one that nobody made here.
        std::fs::create_dir_all(paths.computer("Not a name")).unwrap();
        paths
    }

    /// In the place of the program: on at once, and deaf to its power button.
    async fn program(paths: Paths, mut listener: Listener) {
        while let Ok(stream) = listener.accept().await {
            tokio::spawn(talk(paths.clone(), stream));
        }
    }

    async fn talk(paths: Paths, mut stream: Stream) {
        let mut now = Now {
            on: true,
            shown: true,
            ..Now::default()
        };
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 64];
        loop {
            stream.write_all(&encode(&now).unwrap()).await.unwrap();
            let Ok(read @ 1..) = stream.read(&mut buffer).await else {
                return;
            };
            decoder.push(&buffer[..read]);
            while let Some(order) = decoder.next_message::<Order>().unwrap() {
                match order {
                    Order::Show => now.shown = true,
                    Order::Hide => now.shown = false,
                    Order::TurnOff => now.stays_on = true,
                    Order::Cut => {
                        let ended = serde_json::to_vec(&Ended::default()).unwrap();
                        std::fs::write(paths.computer("work").join(ENDED), ended).unwrap();
                        return ipc::forget(&paths.computer_socket("work")).unwrap();
                    }
                }
            }
        }
    }

    async fn until(computers: &Computers, is: impl Fn(&Computer) -> bool) -> Computer {
        let mut all = computers.all();
        let found = all.wait_for(|all| is(&all[0]));
        let found = tokio::time::timeout(Duration::from_secs(10), found).await;
        found.expect("in time").unwrap()[0].clone()
    }

    fn is(one: &Computer, what: fn(&Now) -> bool) -> bool {
        one.now.as_ref().is_some_and(what)
    }

    #[tokio::test]
    async fn one_is_shown_hidden_and_turned_off_and_outlives_the_daemon() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let begins = paths.clone();
        let launch: Launch = Box::new(move |name| {
            let listener = Listener::bind(&begins.computer_socket(name))?;
            tokio::spawn(program(begins.clone(), listener));
            Ok(())
        });
        let computers = Computers::with(paths.clone(), launch).await;
        assert_eq!(computers.all().borrow().len(), 1);
        assert_eq!(computers.get("work").unwrap().now, None);
        // It is off already.
        computers.order("work", Order::TurnOff).await.unwrap();
        computers.order("work", Order::Show).await.unwrap();
        until(&computers, |one| is(one, |now| now.on && now.shown)).await;
        computers.order("work", Order::Hide).await.unwrap();
        until(&computers, |one| is(one, |now| now.on && !now.shown)).await;
        computers.order("work", Order::TurnOff).await.unwrap();
        assert!(is(&computers.get("work").unwrap(), |now| now.leaving));
        until(&computers, |one| is(one, |now| now.stays_on)).await;
        assert!(computers.delete("work").is_err());

        // A daemon that begins finds it, and does not start another.
        let refuses: Launch = Box::new(|_| Err(io::Error::other("a second one")));
        let again = Computers::with(paths.clone(), refuses).await;
        until(&again, |one| is(one, |now| now.on)).await;
        again.order("work", Order::Show).await.unwrap();
        again.order("work", Order::Cut).await.unwrap();
        let one = until(&again, |one| one.now.is_none()).await;
        assert_eq!(one.error, None);
        again.delete("work").unwrap();
    }

    fn new_one(name: &str) -> NewComputer {
        let choices = Choices {
            cpus: 2,
            memory: 2 << 30,
            sharp: false,
        };
        NewComputer {
            name: name.into(),
            kept: Kept {
                system: "hideos".into(),
                edition: "workstation".into(),
                choices,
            },
        }
    }

    /// How the program that installs a system ends.
    #[derive(Clone, Copy, PartialEq)]
    enum Ends {
        Installed,
        Fails(&'static str),
        /// Without a word, as when it is killed.
        Dies,
        /// Only once its plug is pulled.
        Cut,
    }

    /// Makes `name` with a program that says it installs, and then ends as `ends` says.
    async fn made(
        paths: &Paths,
        name: &str,
        get: impl Get,
        ends: Ends,
        given_up: &Arc<AtomicBool>,
    ) -> (io::Result<()>, Vec<Progress>, Arc<Computers>) {
        let begins = paths.clone();
        let launch: Launch = Box::new(move |name| {
            assert!(begins.computer(name).join(INSTALLER).exists());
            let mut listener = Listener::bind(&begins.computer_socket(name))?;
            let folder = begins.computer(name);
            tokio::spawn(async move {
                let mut stream = listener.accept().await.unwrap();
                let now = Now {
                    installing: Some(40),
                    ..Now::default()
                };
                stream.write_all(&encode(&now).unwrap()).await.unwrap();
                match ends {
                    Ends::Cut => _ = stream.read(&mut [0; 64]).await,
                    _ => tokio::time::sleep(Duration::from_millis(400)).await,
                }
                let error = match ends {
                    Ends::Dies => return,
                    Ends::Fails(why) => Some(why.to_owned()),
                    Ends::Installed => {
                        std::fs::remove_file(folder.join(INSTALLER)).unwrap();
                        None
                    }
                    Ends::Cut => None,
                };
                let ended = serde_json::to_vec(&Ended { error }).unwrap();
                std::fs::write(folder.join(ENDED), ended).unwrap();
            });
            Ok(())
        });
        let computers = Computers::with(paths.clone(), launch).await;
        let (tell, mut told) = mpsc::unbounded_channel();
        let made = computers.make(new_one(name), get, given_up.clone(), tell);
        let made = made.await;
        let mut all = Vec::new();
        while let Some(progress) = told.recv().await {
            all.push(progress);
        }
        (made, all, computers)
    }

    #[tokio::test]
    async fn one_is_made_or_nothing_is_left_of_it() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let get = |file: &Path, _: &AtomicBool, tell: &mut dyn FnMut(u64, u64)| {
            tell(5, 5);
            std::fs::write(file, "image")
        };
        // One that a daemon did not finish.
        let half = paths.computers_dir().join(".old.new");
        std::fs::create_dir_all(&half).unwrap();
        let wanted = Arc::new(AtomicBool::new(false));
        let (result, told, computers) = made(&paths, "home", get, Ends::Installed, &wanted).await;
        result.unwrap();
        assert!(!half.exists());
        let text = |text: &str| Progress::Step { text: text.into() };
        assert_eq!(told[0], text(STEPS[0]));
        assert_eq!(told[1], Progress::Bytes { done: 5, total: 5 });
        assert_eq!(told[2], text(STEPS[1]));
        assert!(matches!(
            told.last(),
            Some(Progress::Doing { done: 40, .. })
        ));
        let one = computers.get("home").unwrap();
        assert_eq!((one.now, one.error), (None, None));
        assert_eq!(look(&paths.computers_dir()).len(), 2);
        // The name is taken now.
        let (result, ..) = made(&paths, "home", get, Ends::Installed, &wanted).await;
        assert!(result.unwrap_err().to_string().contains("exists already"));

        let nothing_is_left = |computers: &Computers| {
            assert!(!computers.has("other"));
            let left = std::fs::read_dir(paths.computers_dir()).unwrap();
            let names = left.map(|one| one.unwrap().file_name().into_string().unwrap());
            assert!(!names.into_iter().any(|name| name.contains("other")));
        };
        let died = "it ended without a word";
        for (ends, why) in [(Ends::Fails("no room"), "no room"), (Ends::Dies, died)] {
            let (result, _, computers) = made(&paths, "other", get, ends, &wanted).await;
            assert_eq!(result.unwrap_err().to_string(), why);
            nothing_is_left(&computers);
        }
        let refused = |_: &Path, _: &AtomicBool, _: &mut dyn FnMut(u64, u64)| {
            Err(io::Error::other("no line"))
        };
        let (result, _, computers) = made(&paths, "other", refused, Ends::Cut, &wanted).await;
        assert_eq!(result.unwrap_err().to_string(), "no line");
        nothing_is_left(&computers);
        // Nobody wants it any more once it installs.
        let given_up = Arc::new(AtomicBool::new(false));
        let later = given_up.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            later.store(true, Ordering::Relaxed);
        });
        let (result, _, computers) = made(&paths, "other", get, Ends::Cut, &given_up).await;
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Interrupted);
        nothing_is_left(&computers);
    }

    #[tokio::test]
    async fn why_one_does_not_start_is_told() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(home.path());
        let file = paths.computer("work").join(ENDED);
        let launch: Launch = Box::new(move |_| {
            let ended = Ended {
                error: Some("its disk is gone".into()),
            };
            std::fs::write(&file, serde_json::to_vec(&ended).unwrap())
        });
        let computers = Computers::with(paths.clone(), launch).await;
        let error = computers.order("work", Order::Show).await.unwrap_err();
        assert_eq!(error.to_string(), "its disk is gone");
        let one = computers.get("work").unwrap();
        assert_eq!(
            (one.now, one.error.as_deref()),
            (None, Some("its disk is gone"))
        );

        let choices = Choices {
            cpus: 6,
            memory: 8 << 30,
            sharp: true,
        };
        computers.set("work", choices.clone()).unwrap();
        assert_eq!(look(&paths.computers_dir())[0].kept.choices, choices);
        assert!(computers.order("other", Order::Show).await.is_err());
        let lock = computer::lock(&paths.computer("work")).unwrap();
        assert!(computers.delete("work").is_err(), "its program is there");
        drop(lock);
        computers.delete("work").unwrap();
        assert!(!paths.computer("work").exists());
        assert!(computers.all().borrow().is_empty());
    }
}
