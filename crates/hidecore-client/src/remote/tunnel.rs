//! One connection: an `ssh` with the engine's socket forwarded through it.

use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_platform::files;
use hidecore_platform::ipc::BlockingStream as Socket;

use super::desk::Desk;
use super::lines::Lines;
use super::program::{Ends, Program};
use super::question::{About, Answer};
#[cfg(windows)]
use super::word;
use super::{Address, Stuck, is_plain_path};
use crate::answer::{self, shown};

/// Runs over there.
const FIND: &str = include_str!("find-docker.sh");

/// How long until the other computer has said where Docker is. `ssh` gives up on a server
/// that is not there before that.
const FOUND: Duration = Duration::from_secs(40);
/// How long Docker may take to answer the first time.
const ANSWERS: Duration = Duration::from_secs(15);
/// How long `ssh` may take to end by itself.
const ENDS: Duration = Duration::from_millis(300);
/// The same when hideCore ends, which has 200 ms for all it still does.
const ENDS_SOON: Duration = Duration::from_millis(80);
/// How long the folder may be in use after that, by a login that was under way.
#[cfg(windows)]
const LET_GO: Duration = Duration::from_secs(2);
/// How often it is asked whether somebody still wants it.
pub const LOOK: Duration = Duration::from_millis(50);

/// The names in the folder of a connection. `ssh` runs there and gets them as they are:
/// it would find something else in a path with a `%` or a `:`.
const CONTROL: &str = "./control";
const DOCKER: &str = "./docker.sock";
const SETTINGS: &str = "ssh_config";
const QUESTIONS: &str = "questions";
#[cfg(windows)]
const HERE: &str = "here";

/// What holds for every computer on the way. `ssh` goes by the first value it finds, so
/// these come before the user's; and it hands the file to the `ssh` that it starts for a jump
/// host, which gets none of the options of its command line.
const ALWAYS: &str = "\
# hideCore's, for its connections to other computers. Made anew for each.
StrictHostKeyChecking ask
CheckHostIP no
UpdateHostKeys no
VerifyHostKeyDNS no
FingerprintHash sha256
VisualHostKey no
ForwardAgent no
ForwardX11 no
Tunnel no
PermitLocalCommand no
ControlMaster no
ControlPath none
ControlPersist no
ConnectTimeout 10
ServerAliveInterval 5
ServerAliveCountMax 2
StreamLocalBindMask 0177
StreamLocalBindUnlink yes
LogLevel ERROR
";

/// Where a connection keeps its files, and by what `ssh` goes.
#[derive(Debug)]
pub struct Place {
    folder: PathBuf,
    /// Where hideCore's own programs find the engine.
    docker: PathBuf,
    questions: PathBuf,
    carries: Carries,
    /// Held while it is in use, so that no other hideCore takes the folder for one that was left.
    #[cfg(windows)]
    here: Option<fs::File>,
    /// The user's settings, and the computer's.
    settings: Vec<PathBuf>,
    /// What `ssh` runs to ask something.
    helper: PathBuf,
}

/// How Docker's connections get to the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carries {
    /// One `ssh` has all of them.
    #[cfg_attr(windows, allow(dead_code))]
    One,
    /// Each has an `ssh` of its own: see [`super::lines`].
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    Each,
}

/// How `ssh` is started for the connections to one computer.
#[derive(Clone, Debug)]
pub struct Way {
    folder: PathBuf,
}

impl Way {
    fn command(&self) -> Command {
        let mut command = Command::new("ssh");
        command.current_dir(&self.folder).env("PATH", path());
        command
    }

    /// One that goes to the server. What is left to say is which one.
    pub fn login(&self) -> Command {
        let mut ssh = self.command();
        ssh.args(["-F", SETTINGS, "-T"])
            // The user's for this server, for a person at a shell. A port that is taken
            // would end ours.
            .args(["-o", "ClearAllForwardings=yes"])
            .args(["-o", "RemoteCommand=none", "-o", "RequestTTY=no"]);
        ssh
    }
}

/// How it is with who wants a connection, while it is being made.
pub enum Wish {
    Goes,
    /// The user has a question to answer, which takes as long as it takes.
    Asks,
    /// Nobody wants it any more, or not like this.
    Ends(Trouble),
}

/// Why there is no connection.
pub enum Trouble {
    /// Worth another try by itself.
    Away(String),
    Stuck(Stuck),
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self::Stuck(Stuck::Other(error.to_string()))
    }
}

impl Place {
    /// A new one, in the folder `within`, that goes by the user's settings.
    pub fn new(within: &Path) -> io::Result<Self> {
        let user = "~/.ssh/config".into();
        #[cfg(unix)]
        let computer = "/etc/ssh/ssh_config".into();
        #[cfg(windows)]
        let computer = {
            let data = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
            PathBuf::from(data).join(r"ssh\ssh_config")
        };
        Self::by(within, vec![user, computer])
    }

    pub fn by(within: &Path, settings: Vec<PathBuf>) -> io::Result<Self> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        files::private_folder(within)?;
        sweep(within);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = within.join(format!("{}-{number}", std::process::id()));
        files::new_private_folder(&folder)?;
        #[cfg(unix)]
        let (docker, questions) = (folder.join("docker.sock"), folder.join(QUESTIONS));
        // Pipes are in no folder. Who else is on this computer does not guess the name, and may
        // not open one.
        #[cfg(windows)]
        let (docker, questions) = {
            let pipe = format!(r"\\.\pipe\hidecore-remote-{}", word()?);
            (pipe.clone().into(), format!("{pipe}-{QUESTIONS}").into())
        };
        Ok(Self {
            #[cfg(windows)]
            here: Some(hold(&folder.join(HERE))?),
            folder,
            docker,
            questions,
            carries: if cfg!(windows) {
                Carries::Each
            } else {
                Carries::One
            },
            settings,
            helper: ourselves()?,
        })
    }

    /// With another program for the questions than this one.
    #[cfg(all(test, target_os = "linux"))]
    pub fn helped_by(mut self, helper: PathBuf) -> Self {
        self.helper = helper;
        self
    }

    /// As on Windows.
    #[cfg(all(test, target_os = "linux"))]
    pub fn with_one_each(mut self) -> Self {
        self.carries = Carries::Each;
        self
    }

    /// The engine's socket while there is a connection.
    pub fn docker(&self) -> PathBuf {
        self.docker.clone()
    }

    /// One where nobody listens.
    pub fn nobody(&self) -> PathBuf {
        let mut path = self.docker.clone().into_os_string();
        path.push("-none");
        path.into()
    }

    fn way(&self) -> Way {
        Way {
            folder: self.folder.clone(),
        }
    }

    /// What an earlier connection left, and the settings.
    fn prepare(&self) -> io::Result<()> {
        for name in ["control", "docker.sock", QUESTIONS, SETTINGS] {
            match fs::remove_file(self.folder.join(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        let mut text = ALWAYS.to_owned();
        for file in &self.settings {
            let file = file.to_str().map(|file| {
                // `ssh` takes both signs on Windows, and one of them for its own between quotes.
                if cfg!(windows) {
                    file.replace('\\', "/")
                } else {
                    file.to_owned()
                }
            });
            let file = file
                .filter(|file| !file.contains(['"', '\n']))
                .ok_or_else(|| io::Error::other("the folder of SSH's settings has an odd name"))?;
            text.push_str(&format!("Include \"{file}\"\n"));
        }
        files::new_private_file(&self.folder.join(SETTINGS))?.write_all(text.as_bytes())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = fs::remove_dir_all(&self.folder);
        #[cfg(windows)]
        {
            drop(self.here.take());
            // Each `ssh` works in it, and Windows removes no folder that a program works in.
            let until = Instant::now() + LET_GO;
            while fs::remove_dir_all(&self.folder).is_err()
                && self.folder.exists()
                && Instant::now() < until
            {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// This program, also after it was replaced by a newer one.
fn ourselves() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        return Ok(format!("/proc/{}/exe", std::process::id()).into());
    }
    std::env::current_exe()
}

/// Where programs are that the user's settings may name, such as one for the way to the
/// server. An app that no terminal started would not find them.
fn path() -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<_> = std::env::split_paths(&path).collect();
    #[cfg(unix)]
    let usual = ["/usr/bin", "/bin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    #[cfg(windows)]
    let usual: Vec<PathBuf> = std::env::var_os("SystemRoot")
        .map(|system| PathBuf::from(system).join(r"System32\OpenSSH"))
        .into_iter()
        .collect();
    for usual in usual {
        if !folders.contains(&usual) {
            folders.push(usual);
        }
    }
    std::env::join_paths(folders).unwrap_or(path)
}

/// Removes what programs left that were killed.
#[cfg(unix)]
fn sweep(within: &Path) {
    for folder in fs::read_dir(within).into_iter().flatten().flatten() {
        let name = folder.file_name();
        let process = name.to_str().and_then(|name| name.split_once('-'));
        let process = process.and_then(|(process, _)| process.parse().ok());
        let process = process.and_then(rustix::process::Pid::from_raw);
        let gone = process.is_some_and(|process| {
            rustix::process::test_kill_process(process) == Err(rustix::io::Errno::SRCH)
        });
        if gone {
            let _ = fs::remove_dir_all(folder.path());
        }
    }
}

/// A file that nobody else opens or removes while this is there.
#[cfg(windows)]
fn hold(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = fs::OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)
}

/// Removes what programs left that were killed. The file that each holds goes first, which
/// fails as long as it is held.
#[cfg(windows)]
fn sweep(within: &Path) {
    for folder in fs::read_dir(within).into_iter().flatten().flatten() {
        if fs::remove_file(folder.path().join(HERE)).is_ok() {
            let _ = fs::remove_dir_all(folder.path());
        }
    }
}

/// Ends with this.
pub struct Tunnel {
    /// Before the first `ssh`, whose end is that of the connection.
    lines: Option<Lines>,
    ssh: Program,
    /// The other computer waits for its end.
    hold: Option<ChildStdin>,
    ended: Arc<AtomicBool>,
    said: Arc<Mutex<Vec<u8>>>,
    there: There,
    /// While it logs in. It goes after `ssh`, which would take the end of a question for an
    /// empty answer, and send that to the server.
    desk: Option<Desk>,
    patience: Duration,
}

/// What the other computer said of its Docker.
#[derive(Clone, Debug, Default)]
pub struct There {
    /// A plain path.
    pub socket: String,
    /// Whether the user of the connection finds a `docker`.
    pub has_command: bool,
}

impl Tunnel {
    /// Returns once Docker answers through it, or when the `wish` for it ends. `ask` gets
    /// what `ssh` asks, and whether it still does. `ended` is called when it ends by itself.
    pub fn open(
        place: &Place,
        address: &Address,
        wish: impl Fn() -> Wish,
        ask: impl Fn(About, &dyn Fn() -> bool) -> Option<Answer> + Send + 'static,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<Self, Trouble> {
        place.prepare()?;
        let way = place.way();
        // Each login would ask it again, also when nobody is there.
        let asks_each_time = Arc::new(AtomicBool::new(false));
        let ask = {
            let (carries, asks_each_time) = (place.carries, asks_each_time.clone());
            move |about: About, is_asked: &dyn Fn() -> bool| {
                if carries == Carries::Each && !matches!(about, About::Key(_)) {
                    asks_each_time.store(true, Ordering::SeqCst);
                    // The end of the question would be an empty answer.
                    while is_asked() {
                        thread::sleep(LOOK);
                    }
                    return None;
                }
                ask(about, is_asked)
            }
        };
        let wish = || match wish() {
            Wish::Goes | Wish::Asks if asks_each_time.load(Ordering::SeqCst) => {
                Wish::Ends(Trouble::Stuck(Stuck::AsksEachTime))
            }
            wish => wish,
        };
        let desk = Desk::open(&place.questions, ask)?;
        let mut ssh = way.login();
        desk.serve(&mut ssh, &place.helper);
        if place.carries == Carries::One {
            ssh.args(["-o", "ControlMaster=yes", "-o"])
                .arg(format!("ControlPath={CONTROL}"));
        }
        ssh.args(address.arguments()).arg("sh");
        let (ssh, ends) = Program::start(&mut ssh).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => {
                Trouble::Stuck(Stuck::Other("There is no ssh on this computer.".to_owned()))
            }
            _ => error.into(),
        })?;
        let Ends {
            input: hold,
            output,
            errors,
        } = ends;
        let mut tunnel = Self {
            lines: None,
            ssh,
            hold: Some(hold),
            ended: Arc::default(),
            said: Arc::default(),
            there: There::default(),
            desk: Some(desk),
            patience: ENDS,
        };
        let said = tunnel.said.clone();
        let hears = thread::spawn(move || hear(errors, &said));
        let (tell, told) = mpsc::channel();
        let over = tunnel.ended.clone();
        thread::spawn(move || {
            // A login may say something first, and the lines have an end.
            for line in answer::lines(BufReader::new(output)).map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                if let Some(word) = line.strip_prefix("hidecore ") {
                    let _ = tell.send(word.to_owned());
                }
            }
            // All of what it said, for the reason.
            let _ = hears.join();
            over.store(true, Ordering::SeqCst);
            drop(tell);
            ended();
        });
        let asked = address.socket.as_deref().unwrap_or_default();
        // One that hangs up at once says why.
        let _ = (tunnel.hold.as_mut().expect("piped"))
            .write_all(format!("asked='{asked}'\n{FIND}").as_bytes());

        let mut until = Instant::now() + FOUND;
        let mut last = Instant::now();
        let mut has_command = true;
        let word = loop {
            let word = told.recv_timeout(LOOK);
            let since = last.elapsed();
            last = Instant::now();
            let wish = wish();
            if let Wish::Asks = wish {
                until += since;
            }
            match word {
                Ok(word) if word == "without" => has_command = false,
                Ok(word) => break word,
                Err(RecvTimeoutError::Disconnected) => return Err(tunnel.why()),
                Err(RecvTimeoutError::Timeout) => {
                    if let Wish::Ends(trouble) = wish {
                        return Err(trouble);
                    }
                    if Instant::now() > until {
                        return Err(Trouble::Away(
                            "The other computer did not say where Docker is.".to_owned(),
                        ));
                    }
                }
            }
        };
        // It is in, and asks no more.
        tunnel.desk = None;
        let socket = match word.split_once(' ') {
            // What it says goes into an argument of `ssh`, which reads some signs as its own.
            Some(("socket", path)) if is_plain_path(path) => path.to_owned(),
            Some(("socket", path)) => {
                let why = format!("Docker's socket has an odd path there: {}", shown(path));
                return Err(Trouble::Stuck(Stuck::Other(why)));
            }
            Some(("denied", path)) => return Err(Trouble::Stuck(Stuck::Denied(shown(path)))),
            _ => return Err(Trouble::Stuck(Stuck::NoDocker)),
        };
        match place.carries {
            Carries::One => forward(&way, &socket)?,
            Carries::Each => {
                let lines = Lines::open(&place.docker, &way, address, &socket, &wish)?;
                tunnel.lines = Some(lines);
            }
        }
        if let Err(error) = ping(&place.docker(), ANSWERS) {
            if tunnel.has_ended() {
                return Err(tunnel.why());
            }
            // `ssh` takes a connection here, and only then asks the server for the other end.
            return Err(Trouble::Stuck(Stuck::Other(match error.kind() {
                io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::BrokenPipe => {
                    "The server does not let SSH forward Docker's socket \
                     (AllowStreamLocalForwarding), or nothing listens on it."
                        .to_owned()
                }
                _ => format!("Docker does not answer there: {error}"),
            })));
        }
        tunnel.there = There {
            socket,
            has_command,
        };
        Ok(tunnel)
    }

    pub fn there(&self) -> &There {
        &self.there
    }

    /// Has it end sooner, for a program that ends.
    pub fn hurry(&mut self) {
        self.patience = ENDS_SOON;
    }

    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// Why `ssh` ended, by its last words.
    pub fn why(&self) -> Trouble {
        reason(&String::from_utf8_lossy(
            &self.said.lock().expect("never poisoned"),
        ))
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.lines = None;
        self.hold = None;
        // One that logs in does not look at that, and may go on to the next question.
        let patience = match self.desk {
            Some(_) => Duration::ZERO,
            None => self.patience,
        };
        if !self.ssh.ends_within(patience) {
            self.ssh.end();
        }
    }
}

/// Has the `ssh` that is there take connections for the engine at `socket`.
fn forward(way: &Way, socket: &str) -> Result<(), Trouble> {
    // By our socket alone, and no settings: the user's forwards would be asked for too.
    let forward = way
        .command()
        .env("SSH_ASKPASS_REQUIRE", "never")
        .args(["-F", "none", "-S", CONTROL, "-O", "forward", "-L"])
        .arg(format!("{DOCKER}:{socket}"))
        .args(["--", "x"])
        .stdin(Stdio::null())
        .output()?;
    if !forward.status.success() {
        let said = shown(String::from_utf8_lossy(&forward.stderr).trim());
        return Err(Trouble::Away(format!("SSH did not forward Docker: {said}")));
    }
    Ok(())
}

/// Keeps the last that `ssh` says, and reads all of it.
pub fn hear(mut errors: impl Read, said: &Mutex<Vec<u8>>) {
    const MOST: usize = 4096;
    let mut piece = [0; 1024];
    while let Ok(read @ 1..) = errors.read(&mut piece) {
        let mut said = said.lock().expect("never poisoned");
        said.extend_from_slice(&piece[..read]);
        let more = said.len().saturating_sub(MOST);
        said.drain(..more);
    }
}

/// What the words of `ssh` mean. Those it has none of are no reason to try again.
pub fn reason(said: &str) -> Trouble {
    let last = said.lines().map(str::trim).rfind(|line| !line.is_empty());
    let last = shown(last.unwrap_or("SSH ended without a word"));
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if has(&["IDENTIFICATION HAS CHANGED"]) {
        return Trouble::Stuck(Stuck::Changed(last));
    }
    if has(&["host key is known for", "Host key verification failed"]) {
        return Trouble::Stuck(Stuck::Unknown);
    }
    if has(&["Permission denied (", "Too many authentication failures"]) {
        return Trouble::Stuck(Stuck::Refused(last));
    }
    let network = [
        "Connection refused",
        "Connection reset",
        "Connection closed",
        "Connection to",
        "Could not resolve",
        "Host is down",
        "Network is down",
        "Network is unreachable",
        "No route to host",
        "Operation timed out",
        "Connection timed out",
        "Broken pipe",
        "not responding",
        "Software caused connection abort",
        // On Windows it may know no words for why.
        "ssh: connect to host ",
        "kex_exchange_identification: read",
    ];
    if said.trim().is_empty() || has(&network) {
        return Trouble::Away(last);
    }
    Trouble::Stuck(Stuck::Other(format!("SSH says: {last}")))
}

/// Whether Docker answers on `socket` within `limit`.
pub fn ping(socket: &Path, limit: Duration) -> io::Result<()> {
    let mut stream = answer::Timed::new(Socket::connect(socket)?, Some(limit));
    stream.write_all(b"GET /_ping HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")?;
    let mut answer = [0; 12];
    stream.read_exact(&mut answer)?;
    match &answer {
        b"HTTP/1.1 200" => Ok(()),
        other => Err(io::Error::other(shown(&String::from_utf8_lossy(other)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git on Windows changes them unless told not to, and no shell reads the script then.
    #[test]
    fn the_script_has_the_line_ends_of_linux() {
        assert!(!FIND.contains('\r'));
    }

    #[test]
    fn what_may_be_over_soon_is_tried_again() {
        for said in [
            "",
            "ssh: connect to host nas port 22: Connection refused",
            "ssh: connect to host nas port 22: Unknown error",
            "kex_exchange_identification: read: Connection reset by peer",
        ] {
            assert!(matches!(reason(said), Trouble::Away(_)), "{said}");
        }
        for said in [
            "Bad owner or permissions on C:\\Users\\ana/.ssh/config",
            "kex_exchange_identification: banner line contains invalid characters",
        ] {
            assert!(
                matches!(reason(said), Trouble::Stuck(Stuck::Other(_))),
                "{said}"
            );
        }
    }
}
