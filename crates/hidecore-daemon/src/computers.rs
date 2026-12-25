//! Whole computers (ADR 0042), each in a program of its own that has its window. That
//! program outlives the daemon: an update of hideCore must not turn a computer off. So the
//! daemon finds those that run by their sockets, and starts the others.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hidecore_core::computer::{self, Choices, Computer, ENDED, Ended, Kept, Now, Order, SETTINGS};
use hidecore_core::machine::check_name;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_platform::ipc::{self, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

/// The longest that its program may take until it listens.
const APPEARS: Duration = Duration::from_secs(20);

/// Starts the program for the computer of a name.
type Launch = Box<dyn Fn(&str) -> io::Result<()> + Send + Sync>;

pub struct Computers {
    paths: Paths,
    launch: Launch,
    all: watch::Sender<Vec<Computer>>,
    /// To the programs that run.
    orders: Mutex<HashMap<String, mpsc::UnboundedSender<Order>>>,
}

impl Computers {
    /// Those there are, on a Mac that can have any.
    pub async fn find(paths: Paths) -> Arc<Self> {
        let home = paths.expand("~");
        Self::with(paths, Box::new(move |name| launch(&home, name))).await
    }

    async fn with(paths: Paths, launch: Launch) -> Arc<Self> {
        let this = Arc::new(Self {
            all: watch::Sender::new(look(&paths.computers_dir())),
            paths,
            launch,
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

    /// Does what the user wants of one. One that is off is started to be shown.
    pub async fn order(self: &Arc<Self>, name: &str, order: Order) -> io::Result<()> {
        if self.get(name)?.now.is_none() {
            return match order {
                Order::Show => self.start(name).await,
                Order::Hide | Order::TurnOff | Order::Cut => Ok(()),
            };
        }
        if order == Order::TurnOff {
            self.change(name, |one| {
                if let Some(now) = &mut one.now {
                    now.stays_on = false;
                }
            });
        }
        let orders = self.orders.lock().expect("never poisoned");
        match orders.get(name).map(|to| to.send(order)) {
            Some(Ok(())) => Ok(()),
            // It starts, and its window comes by itself.
            None if order == Order::Show => Ok(()),
            _ => Err(io::Error::other(format!(
                "{name} is not ready for that yet"
            ))),
        }
    }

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
                return Err(io::Error::other(
                    "it does not start. macOS may be waiting for an answer on the screen",
                ));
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

/// Starts the program, an app of its own inside of hideCore's. Not through `open`: macOS would
/// then take it for another app than hideCore, and ask the user again for each folder.
fn launch(home: &Path, name: &str) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let here = exe.parent().unwrap_or(Path::new("/"));
    let inside = here.join("../Helpers/hideCore Computer.app/Contents/MacOS/hidecore-computer");
    let program = match inside.canonicalize() {
        Ok(program) => program,
        // Of a build that is in no app.
        Err(_) => here.join("hidecore-computer"),
    };
    let mut command = Command::new(program);
    command.arg(name).arg("--home").arg(home);
    // launchd ends what is in the daemon's own group together with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.stdin(Stdio::null()).spawn()?;
    // Whoever started it has to take note of its end.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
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
            stays_on: false,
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
