//! A whole computer on Linux (ADR 0050): QEMU, with KVM, that nobody but this program speaks to.
//! It is the same to the rest of this program as `hidecore_platform::macos::computer` is.
//!
//! QEMU is a program of its own, and ends with this one. What the two say to each other goes
//! through sockets that have no name: QEMU is born with their other ends. So nobody else can
//! open them, and no port is opened.

mod arguments;
mod network;
mod qmp;
mod screen;
mod sound;
mod window;

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Duration;

use hidecore_core::qemu::{self, Image, Qemu};
use hidecore_platform::console;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Pid, Signal, getppid, set_parent_process_death_signal};
use serde_json::Value;

use arguments::{Ends, Has, arguments};
use hidecore_core::computer::Trouble;
use qmp::Qmp;
use screen::{Shows, Word};
pub use screen::{WINDOW, show};
use window::Window;

/// How long the system inside may take to end, once it was asked to. hideOS asks its user
/// first, and goes on by itself after a minute.
const GRACE: Duration = Duration::from_secs(90);
/// How long QEMU may take to end, once its plug is pulled.
const CUTS: Duration = Duration::from_secs(5);
/// After this it is tried again whether there is room on the disk.
const ROOM: Duration = Duration::from_secs(5);
/// If nothing was heard for so long after that, there is.
const GOES: Duration = Duration::from_secs(1);

/// What passt complains of, in the computer's folder.
const NETWORK: &str = "network.log";

/// What to start, and with which devices.
#[derive(Clone, Debug)]
pub struct Computer {
    pub name: String,
    pub cpus: usize,
    /// Bytes.
    pub memory: u64,
    /// The first is the one it starts from.
    pub disks: Vec<Disk>,
    /// Ways to talk to what is inside.
    pub ports: Vec<Port>,
    /// What is this computer's own beside its disk is kept here: who it is, its firmware's
    /// settings, what its console says and what QEMU complains of.
    pub folder: PathBuf,
    /// The screen at first.
    pub screen: (u32, u32),
    /// Every pixel of this computer's screen.
    pub is_sharp: bool,
    /// Whether its window is there from the start.
    pub is_shown: bool,
}

#[derive(Clone, Debug)]
pub struct Disk {
    pub path: PathBuf,
    pub read_only: bool,
}

/// What the system inside finds as `/dev/virtio-ports/NAME`. What it writes there comes out of
/// the other end of `stream`, and the other way around.
#[derive(Clone, Debug)]
pub struct Port {
    pub name: String,
    pub stream: Arc<UnixStream>,
}

/// What became of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The machine runs: its firmware begins, for the first time or anew.
    Started,
    Shown,
    /// Its window was closed. It goes on.
    Hidden,
    /// Whether it is in this trouble.
    Trouble(Trouble, bool),
    /// Its power button was pressed.
    Leaving,
    /// It was asked to end, and does not within [`GRACE`]. It goes on.
    StaysOn,
    /// It has ended, or never began.
    Ended(Result<(), String>),
}

/// What the main thread hears of.
enum Message {
    Show,
    Hide,
    TurnOff,
    Cut,
    /// The session of the user ends, and this program with it.
    Leave,
    /// `None`: QEMU says nothing more.
    Told(Option<qmp::Event>),
    /// So long after the power button was pressed for that time.
    Late(u32),
    /// There may be room on the disk again.
    Retry,
    /// There was no such complaint since that one.
    Goes(u32),
    /// Its window with this number says something, or was closed.
    Window(u32, Option<Word>),
    /// passt has ended.
    NoNetwork,
    /// It had its time to end.
    Kill,
    Gone(io::Result<ExitStatus>),
}

/// To the one computer of this process.
static RUNNING: OnceLock<mpsc::Sender<Message>> = OnceLock::new();

/// Tells a computer that runs in this process what to do.
#[derive(Clone, Copy, Debug)]
pub struct Remote;

impl Remote {
    /// Opens its window, or brings it to the front.
    pub fn show(self) {
        tell(Message::Show);
    }

    /// Closes its window. It goes on.
    pub fn hide(self) {
        tell(Message::Hide);
    }

    /// Presses the power button: the system inside ends by itself.
    pub fn turn_off(self) {
        tell(Message::TurnOff);
    }

    /// Pulls the plug. What was not written yet is lost.
    pub fn cut(self) {
        tell(Message::Cut);
    }
}

fn tell(message: Message) {
    if let Some(running) = RUNNING.get() {
        // Its end ends the process.
        let _ = running.send(message);
    }
}

fn tell_after(time: Duration, message: Message) {
    std::thread::spawn(move || {
        std::thread::sleep(time);
        tell(message);
    });
}

struct Machine<F> {
    qmp: Qmp,
    process: Pid,
    /// How it ends, once QEMU says so.
    ended: Option<Result<(), String>>,
    /// How often it was asked to end: an older question is no longer of interest.
    asked: u32,
    is_asked: bool,
    /// The user's session ends.
    is_leaving: bool,
    shows: Shows,
    window: Option<Window>,
    /// How many windows it had: one that is still closing is no longer of interest.
    windows: u32,
    /// How often its disk had no room.
    full: u32,
    troubles: Vec<Trouble>,
    on: F,
}

impl<F: Fn(Event)> Machine<F> {
    fn hear(&mut self, message: Message) {
        match message {
            Message::Show => self.show(),
            Message::Hide => {
                if let Some(window) = &self.window {
                    window.close();
                }
            }
            Message::Window(number, word) if number == self.windows => self.window_says(word),
            Message::Window(..) => {}
            // It goes with QEMU, too.
            Message::NoNetwork if self.ended.is_none() => self.trouble(Trouble::Network, true),
            Message::NoNetwork => {}
            Message::Goes(full) if full == self.full => self.trouble(Trouble::Disk, false),
            Message::Goes(_) => {}
            Message::TurnOff => self.turn_off(),
            Message::Leave => {
                self.is_leaving = true;
                self.turn_off();
            }
            Message::Cut => self.cut(),
            Message::Late(asked) if asked == self.asked && self.is_asked => {
                if self.is_leaving {
                    self.cut();
                } else {
                    self.is_asked = false;
                    (self.on)(Event::StaysOn);
                }
            }
            Message::Late(_) => {}
            Message::Told(Some(event)) => self.told(&event),
            Message::Retry => {
                let _ = self.qmp.ask("cont", Value::Null);
                tell_after(GOES, Message::Goes(self.full));
            }
            Message::Kill => {
                let _ = rustix::process::kill_process(self.process, Signal::KILL);
            }
            Message::Told(None) | Message::Gone(_) => {
                unreachable!("the end is heard of by who waits for it")
            }
        }
    }

    fn told(&mut self, event: &qmp::Event) {
        match event.name.as_str() {
            "SHUTDOWN" => {
                self.ended = Some(match event.data["reason"].as_str() {
                    Some("guest-panic") => Err("the system inside crashed".to_owned()),
                    _ => Ok(()),
                });
            }
            "RESET" => {
                // Restart was chosen where it asked whether to turn off, or it wanted to anyway.
                self.is_asked = false;
                (self.on)(Event::Started);
                if self.is_leaving {
                    self.turn_off();
                }
            }
            // QEMU holds the machine where it could not write, which is how a full disk ends
            // well: the write is tried again, and the system inside hears of nothing.
            "BLOCK_IO_ERROR" if event.data["action"] == "stop" => {
                self.full = self.full.wrapping_add(1);
                self.trouble(Trouble::Disk, true);
                tell_after(ROOM, Message::Retry);
            }
            _ => {}
        }
    }

    fn show(&mut self) {
        if let Some(window) = &self.window {
            return window.say(&Word::Front);
        }
        self.windows = self.windows.wrapping_add(1);
        let number = self.windows;
        let hear = move |word| tell(Message::Window(number, word));
        match Window::open(&self.shows, &self.qmp, hear) {
            Ok(window) => {
                self.window = Some(window);
                self.tell_window();
            }
            Err(error) => self.no_window(&error.to_string()),
        }
    }

    fn window_says(&mut self, word: Option<Word>) {
        match word {
            Some(Word::Shown) => {
                self.trouble(Trouble::Window, false);
                (self.on)(Event::Shown);
            }
            Some(Word::Failed(why)) => self.no_window(&why),
            Some(_) => {}
            None => {
                self.window = None;
                (self.on)(Event::Hidden);
            }
        }
    }

    fn no_window(&mut self, why: &str) {
        eprintln!("hidecore-computer: it has no window: {why}");
        self.trouble(Trouble::Window, true);
    }

    fn trouble(&mut self, trouble: Trouble, is: bool) {
        if self.troubles.contains(&trouble) == is {
            return;
        }
        match is {
            true => self.troubles.push(trouble),
            false => self.troubles.retain(|one| *one != trouble),
        }
        (self.on)(Event::Trouble(trouble, is));
        self.tell_window();
    }

    /// The window says the worst of it.
    fn tell_window(&self) {
        let Some(window) = &self.window else { return };
        let worst = self.troubles.iter().min();
        window.say(&Word::Trouble(worst.map(|trouble| screen::Trouble {
            text: trouble.text().to_owned(),
            stands: *trouble == Trouble::Disk,
        })));
    }

    fn turn_off(&mut self) {
        self.asked = self.asked.wrapping_add(1);
        if self.qmp.ask("system_powerdown", Value::Null).is_err() {
            return;
        }
        self.is_asked = true;
        (self.on)(Event::Leaving);
        tell_after(GRACE, Message::Late(self.asked));
    }

    fn cut(&self) {
        // It writes what it has been given, and ends.
        let _ = self.qmp.ask("quit", Value::Null);
        tell_after(CUTS, Message::Kill);
    }
}

/// Starts the computer and stays until it has ended, which ends the process: with 0 after a
/// power-off, and with 1 if it failed. `on` hears of all that happens.
///
/// It must be called on the main thread, whose end is QEMU's. It only returns if the computer
/// cannot be made.
pub fn run(computer: &Computer, on: impl Fn(Event) + 'static) -> Result<(), String> {
    let (send, messages) = mpsc::channel();
    RUNNING
        .set(send)
        .map_err(|_| "it runs already".to_owned())?;
    let wrong = |error: io::Error| error.to_string();
    let qemu = qemu::find().map_err(|lacks| lacks.to_string())?;
    check(computer).map_err(wrong)?;
    let complaints = computer.folder.join("qemu.log");
    let (mut child, monitor) = start(computer, &qemu, &complaints).map_err(wrong)?;
    let process = Pid::from_child(&child);
    std::thread::spawn(move || tell(Message::Gone(child.wait())));
    leave_with_the_session().map_err(wrong)?;

    let qmp = Qmp::new(monitor, |event| tell(Message::Told(event)));
    let Ok(qmp) = qmp else {
        // It ended before it said a word. Or it is none.
        let _ = rustix::process::kill_process(process, Signal::KILL);
        return Err(why("QEMU", &complaints, None));
    };
    let early: Vec<_> = messages.try_iter().collect();
    if early
        .iter()
        .any(|message| matches!(message, Message::NoNetwork))
    {
        // It never began: that is not for the user to find out inside.
        let _ = rustix::process::kill_process(process, Signal::KILL);
        let why = why("passt", &computer.folder.join(NETWORK), None);
        return Err(format!("its network cannot start: {why}"));
    }
    let mut machine = Machine {
        qmp,
        process,
        ended: None,
        asked: 0,
        is_asked: false,
        is_leaving: false,
        shows: Shows {
            name: computer.name.clone(),
            folder: computer.folder.clone(),
            size: computer.screen,
            is_sharp: computer.is_sharp,
        },
        window: None,
        windows: 0,
        full: 0,
        troubles: Vec::new(),
        on,
    };
    (machine.on)(Event::Started);
    if computer.is_shown {
        machine.show();
    }
    // Two threads tell of its end, and the last that it said is why.
    let (mut is_silent, mut gone) = (false, None);
    for message in early.into_iter().chain(messages) {
        match message {
            Message::Told(None) => is_silent = true,
            Message::Gone(status) => gone = Some(status),
            other => machine.hear(other),
        }
        let Some(status) = gone.take_if(|_| is_silent) else {
            continue;
        };
        let how = machine.ended.take();
        let how = how.unwrap_or_else(|| Err(why("QEMU", &complaints, status.ok())));
        let code = i32::from(how.is_err());
        // Its window goes first.
        machine.window = None;
        (machine.on)(Event::Ended(how));
        std::process::exit(code);
    }
    unreachable!("this program keeps a sender")
}

/// QEMU's command line has only room for paths that are text.
fn check(computer: &Computer) -> io::Result<()> {
    let disks = computer.disks.iter().map(|disk| &disk.path);
    match disks
        .chain([&computer.folder])
        .find(|path| path.to_str().is_none())
    {
        Some(path) => Err(io::Error::other(format!(
            "QEMU cannot be told of {}, which is no text",
            path.display()
        ))),
        None => Ok(()),
    }
}

/// Starts QEMU, and gives this program's end of its monitor.
fn start(computer: &Computer, qemu: &Qemu, complaints: &Path) -> io::Result<(Child, UnixStream)> {
    let folder = &computer.folder;
    let settings = Image {
        file: folder.join("firmware"),
        format: String::new(),
    };
    let settings = Image {
        format: settings_of(&settings.file, &qemu.firmware.settings)?,
        ..settings
    };
    let id = identifier(&folder.join("identifier"))?;
    let (monitor, its_monitor) = UnixStream::pair()?;
    let (network, its_network) = UnixStream::pair()?;
    let gone = || tell(Message::NoNetwork);
    network::start(network.into(), &folder.join(NETWORK), gone)?;
    let its_console = console::keep(&folder.join("console.log"))?;
    let mut inherited: Vec<OwnedFd> =
        vec![its_monitor.into(), its_network.into(), its_console.into()];
    for port in &computer.ports {
        inherited.push(port.stream.try_clone()?.into());
    }
    for end in &inherited {
        fcntl_setfd(end, FdFlags::empty())?;
    }
    let ends: Vec<_> = inherited.iter().map(AsRawFd::as_raw_fd).collect();
    let ends = Ends {
        monitor: ends[0],
        network: ends[1],
        console: ends[2],
        ports: ends[3..].to_vec(),
    };
    let has = Has {
        virtio_sound: has_device(&qemu.program, "virtio-sound-pci")?,
        sound: sound::driver(&qemu.program)?,
    };
    let mut command = with_us(&qemu.program);
    let child = command
        .args(arguments(computer, qemu, &settings, &id, &has, &ends))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(complaints)?)
        .spawn()?;
    Ok((child, monitor))
}

/// Whether QEMU knows a device.
fn has_device(program: &Path, name: &str) -> io::Result<bool> {
    let known = Command::new(program).args(["-device", "help"]).output()?;
    let name = format!("name \"{name}\"");
    Ok(String::from_utf8_lossy(&known.stdout).contains(&name))
}

/// The computer's own copy of what its firmware keeps, made anew where there is none that fits
/// the firmware: a distribution may have come to a larger one. hideOS starts without, too. It
/// says of which format it is.
fn settings_of(copy: &Path, template: &Image) -> io::Result<String> {
    let of = |file: &Path| -> io::Result<(&str, u64)> {
        let mut begins = Vec::new();
        File::open(file)?.take(4).read_to_end(&mut begins)?;
        if begins == *b"QFI\xfb" {
            // This one tells its own size, and QEMU compares it.
            return Ok(("qcow2", 0));
        }
        Ok(("raw", std::fs::metadata(file)?.len()))
    };
    let wanted = of(&template.file)?;
    if !of(copy).is_ok_and(|has| has == wanted) {
        let new = copy.with_extension("new");
        // Not with the distribution's permissions: those may be for reading only.
        std::io::copy(&mut File::open(&template.file)?, &mut File::create(&new)?)?;
        std::fs::rename(new, copy)?;
    }
    Ok(wanted.0.to_owned())
}

/// Who the computer is, for as long as it is there.
fn identifier(file: &Path) -> io::Result<String> {
    if let Ok(id) = std::fs::read_to_string(file)
        && !id.trim().is_empty()
    {
        return Ok(id.trim().to_owned());
    }
    let id = std::fs::read_to_string("/proc/sys/kernel/random/uuid")?;
    std::fs::write(file, &id)?;
    Ok(id.trim().to_owned())
}

/// Why QEMU or passt ended by itself: the last that it complained of.
fn why(program: &str, complaints: &Path, status: Option<ExitStatus>) -> String {
    let said = (|| {
        let mut file = File::open(complaints)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(4096)))?;
        let mut said = Vec::new();
        file.read_to_end(&mut said)?;
        io::Result::Ok(String::from_utf8_lossy(&said).into_owned())
    })();
    let said = said.unwrap_or_default();
    let last = said.lines().rfind(|line| !line.trim().is_empty());
    if let Some(last) = last {
        let last = last.trim();
        let last = last.split_once(": ").map_or(last, |(_, rest)| rest);
        return format!("{program} ended: {last}");
    }
    match status.and_then(|status| status.signal()) {
        Some(signal) => format!("{program} ended by signal {signal}"),
        None => format!("{program} ended without a word"),
    }
}

/// The word that makes this program one that becomes another: see [`with_us`].
pub const WITH_US: &str = "--with";

/// A program that ends with this one, whatever ends this one. The kernel does it for who asks,
/// which this program does as a child of itself, before it becomes the other.
fn with_us(program: &Path) -> Command {
    let mut command = Command::new("/proc/self/exe");
    let us = std::process::id().to_string();
    command.arg(WITH_US).arg(us).arg(program);
    command
}

/// Becomes the program that [`with_us`] named. It only returns if it cannot.
pub fn become_another(mut words: impl Iterator<Item = OsString>) -> io::Error {
    let us = words.next().and_then(|us| us.to_str()?.parse().ok());
    let (Some(us), Some(program)) = (us, words.next()) else {
        return io::ErrorKind::InvalidInput.into();
    };
    // What it was given is written before it ends.
    if let Err(error) = set_parent_process_death_signal(Some(Signal::TERM)) {
        return error.into();
    }
    // It ended meanwhile.
    if getppid().map(Pid::as_raw_nonzero).map(i32::from) != Some(us) {
        return io::ErrorKind::BrokenPipe.into();
    }
    Command::new(program).args(words).exec()
}

/// Has the computer turned off when the session ends, which is what a service manager's signal
/// says. A second one pulls the plug.
fn leave_with_the_session() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut ends = {
        let _inside = runtime.enter();
        signal(SignalKind::terminate())?
    };
    std::thread::spawn(move || {
        runtime.block_on(async {
            ends.recv().await;
            tell(Message::Leave);
            while ends.recv().await.is_some() {
                tell(Message::Cut);
            }
        });
    });
    Ok(())
}
