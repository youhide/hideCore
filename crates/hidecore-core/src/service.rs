//! Who starts `hidecored` on Linux, keeps it running and ends it (ADR 0043): the user's
//! systemd, their oxinit, or somebody that hideCore knows nothing of. The command line, the
//! daemon and the app all go by [`Manager::current`].

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use rustix::net::sockopt::socket_peercred;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};

use crate::config::WRONG_EXIT;
use crate::{boxed, cgroups};

/// Where a package puts hideCore, with a service and a profile of its own.
pub const PACKAGED: &str = "/usr/lib/hidecore";

/// Its name for systemd, and the name of its cgroup for both.
const SERVICE: &str = "hidecore.service";
/// Its name for oxinit.
const UNIT: &str = "hidecore";
/// The first oxinit that can have it.
const OXINIT: [u32; 3] = [0, 2, 3];
/// The cgroup below the service's that the daemon runs in.
const DAEMON: &str = "daemon";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    Systemd,
    Oxinit,
    /// An oxinit that does not know our unit's `subgroup`, and refuses the unit for it. The
    /// daemon runs beside it, by itself.
    OlderOxinit,
    /// Another one, or the user themselves. A daemon that runs is used as it is.
    Other,
}

impl Manager {
    /// The one that has this user's services.
    pub fn current() -> Self {
        // The settings ask each time they are drawn. The one that runs stays while the
        // session does.
        static CURRENT: OnceLock<Manager> = OnceLock::new();
        *CURRENT.get_or_init(|| {
            let user = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
            match Self::of(Path::new("/run"), user.as_deref()) {
                Self::Oxinit if !oxctl(&["version"]).is_ok_and(|said| has_subgroups(&said)) => {
                    Self::OlderOxinit
                }
                found => found,
            }
        })
    }

    fn of(run: &Path, user: Option<&Path>) -> Self {
        // As `sd_booted` tells it.
        if run.join("systemd/system").is_dir() {
            Self::Systemd
        } else if user.is_some_and(|user| user.join("oxinit/control.sock").exists()) {
            Self::Oxinit
        } else {
            Self::Other
        }
    }

    /// Why hideCore is not a service of the user's here, for one that could be.
    pub fn problem(self) -> Option<String> {
        let [major, minor, patch] = OXINIT;
        (self == Self::OlderOxinit).then(|| {
            format!(
                "hideCore runs by itself here, and does not come back alone if it breaks: as a \
                 service it needs oxinit {major}.{minor}.{patch} or newer"
            )
        })
    }

    /// Whether the user can say that hideCore starts at login. oxinit starts what the
    /// system's own units ask for.
    pub fn asks_about_login(self) -> bool {
        self == Self::Systemd
    }

    /// Whether it keeps the daemon running, or is to.
    pub fn is_on(self) -> bool {
        match self {
            Self::Systemd => {
                let asked = Command::new("systemctl")
                    .args(["--user", "--quiet", "is-active", SERVICE])
                    .status();
                asked.is_ok_and(|status| status.success())
            }
            Self::Oxinit => oxctl(&["status", UNIT]).is_ok_and(|said| is_up(&said)),
            Self::OlderOxinit | Self::Other => false,
        }
    }

    /// Whether this process is what it started.
    pub fn has_started_this(self) -> bool {
        let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let in_service = cgroup
            .lines()
            .any(|line| line.split('/').any(|part| part == SERVICE));
        matches!(self, Self::Systemd | Self::Oxinit) && in_service
    }

    /// Starts the daemon of the app at `app`, in the place of one that it runs.
    pub fn start(self, app: &Path) -> io::Result<()> {
        let daemon = app.join("bin/hidecored");
        match self {
            Self::Systemd => {
                put(&unit_file()?, app, || unit(&daemon))?;
                systemctl(&["daemon-reload"])?;
                // Whether it starts at login too, it sees to itself (ADR 0035).
                systemctl(&["restart", SERVICE])
            }
            Self::Oxinit => {
                put(&oxinit_file()?, app, || oxinit_unit(&daemon))?;
                oxctl(&["reload"])?;
                let verb = if self.is_on() { "restart" } else { "start" };
                oxctl(&[verb, UNIT]).map(drop)
            }
            Self::OlderOxinit => self.start_apart(&daemon).map_err(|error| {
                let why = self.problem().unwrap_or_default();
                io::Error::other(format!("{error}. {why}"))
            }),
            Self::Other => Err(io::Error::other(format!(
                "nobody here is known to start hideCore: this computer has neither systemd nor \
                 oxinit for your services. Have your session start {}, in a cgroup that is yours, \
                 or run it in a terminal that stays open",
                daemon.display()
            ))),
        }
    }

    /// Starts the daemon by itself, in a cgroup of its own where a service would have one.
    fn start_apart(self, daemon: &Path) -> io::Result<()> {
        let own = Path::new(SERVICE).join(DAEMON);
        self.in_cgroup(&own, daemon)?.spawn().map(drop)
    }

    /// A program that begins in the cgroup `own` beside the user's services.
    fn in_cgroup(self, own: &Path, program: &Path) -> io::Result<Command> {
        // It is there before the program runs: the daemon looks for its cgroup at once.
        const RUN: &str = r#"echo $$ > "$1" && shift && exec "$@""#;
        let services = self.cgroups()?;
        let services = services.ok_or_else(|| io::Error::other("oxinit has no cgroup"))?;
        let own = services.join(own);
        fs::create_dir_all(&own)?;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", RUN, "sh"])
            .args([&own.join("cgroup.procs"), program]);
        quietly(&mut command);
        Ok(command)
    }

    /// Starts a program that goes on when the daemon ends, which starts it: neither it nor its
    /// service takes the program along. `name` is one that no other has while this one runs.
    ///
    /// With systemd it hears of the session's end as a service does, and has `ends` until it is
    /// killed. Nobody else tells it.
    pub fn start_beside(
        self,
        name: &str,
        program: &Path,
        args: &[&OsStr],
        ends: Duration,
    ) -> io::Result<()> {
        let mut command = match self {
            Self::Systemd => {
                let mut words = transient(name, ends);
                words.push(plain(program.as_os_str()));
                words.extend(args.iter().map(|arg| plain(arg)));
                let words: Vec<_> = words.iter().map(OsString::as_os_str).collect();
                return ask("systemd-run", &words).map(drop);
            }
            Self::Oxinit | Self::OlderOxinit => self.in_cgroup(Path::new(name), program)?,
            Self::Other => {
                let mut command = Command::new(program);
                quietly(&mut command);
                command
            }
        };
        let mut child = command.args(args).spawn()?;
        // Whoever started it has to take note of its end.
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    /// Has `clear` take away what a daemon that was killed left in the service's cgroup: its
    /// box's. Nothing can start there while it hands controllers on to others. A systemd
    /// before 258 cannot remove those that a machine's system made, which belong to its
    /// users, and neither can oxinit. Both can start another beside those, below the
    /// service's cgroup, but not every systemd.
    pub fn free(self, clear: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        // Where that cannot be told, the manager may start it all the same.
        let services = self.cgroups().ok().flatten();
        let Some(service) = services.and_then(|top| find(&top, SERVICE)) else {
            return Ok(());
        };
        let left = service.join(boxed::CGROUP);
        // Whatever runs there is the manager's to end first.
        if !left.exists() || !cgroups::is_empty(&service)? {
            return Ok(());
        }
        match self {
            Self::Systemd => {
                // It may be about to try once more.
                systemctl(&["stop", SERVICE])?;
                clear(&left)?;
                // It gave up after a few tries, and would count this one too.
                let _ = systemctl(&["reset-failed", SERVICE]);
            }
            Self::Oxinit => {
                // An error is that it does not run.
                let _ = oxctl(&["stop", UNIT]);
                clear(&left)?;
            }
            Self::OlderOxinit => clear(&left)?,
            Self::Other => {}
        }
        Ok(())
    }

    /// The cgroup that it keeps all of this user's services in.
    fn cgroups(self) -> io::Result<Option<PathBuf>> {
        let path = match self {
            Self::Systemd => {
                let asked = Command::new("systemctl")
                    .args(["--user", "show", "--property=ControlGroup", "--value"])
                    .output()?;
                let said = String::from_utf8_lossy(&asked.stdout).into_owned();
                asked.status.success().then_some(said)
            }
            Self::Oxinit | Self::OlderOxinit => {
                // Who listens there is oxinit, in a cgroup beside its services'.
                let run = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
                let pid = listener(&Path::new(&run).join("oxinit/control.sock"))?;
                let its = fs::read_to_string(format!("/proc/{pid}/cgroup"))?;
                beside(&its)
            }
            Self::Other => None,
        };
        let path = path.map(|path| path.trim().trim_start_matches('/').to_owned());
        Ok(path
            .filter(|path| !path.is_empty())
            .map(|path| Path::new("/sys/fs/cgroup").join(path)))
    }

    /// Whether it has a service for the daemon, which then is its to stop.
    pub fn has_service(self) -> io::Result<bool> {
        Ok(match self {
            Self::Systemd => {
                let packaged = Path::new("/usr/lib/systemd/user").join(SERVICE);
                unit_file()?.exists() || packaged.exists()
            }
            Self::Oxinit => oxctl(&["status", UNIT]).is_ok(),
            Self::OlderOxinit | Self::Other => false,
        })
    }

    /// Stops the daemon, and takes away the service that [`Self::start`] wrote. It may
    /// return before the daemon is gone.
    pub fn stop(self) -> io::Result<()> {
        let taken = |file: PathBuf| match fs::remove_file(file) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        };
        match self {
            Self::Systemd => {
                systemctl(&["disable", "--quiet", "--now", SERVICE])?;
                taken(unit_file()?)?;
                systemctl(&["daemon-reload"])
            }
            Self::Oxinit => {
                if self.is_on() {
                    oxctl(&["stop", UNIT])?;
                }
                if taken(oxinit_file()?)? {
                    oxctl(&["reload"])?;
                }
                Ok(())
            }
            Self::OlderOxinit | Self::Other => Ok(()),
        }
    }

    /// Has it start the service at login, or not. One that runs does so on.
    pub fn enable(self, on: bool) -> io::Result<()> {
        if !self.asks_about_login() {
            return Ok(());
        }
        let asked = Command::new("systemctl")
            .args(["--user", "--quiet", "is-enabled", SERVICE])
            .output()?;
        if asked.status.success() == on {
            return Ok(());
        }
        systemctl(&["--quiet", if on { "enable" } else { "disable" }, SERVICE])
    }

    /// How a daemon gets a cgroup of its own, for one that has none.
    pub fn gives_cgroups(self) -> &'static str {
        match self {
            Self::Systemd => {
                "start it with `hidecore start`, or in a service: systemd-run --user -p \
                 Delegate=yes hidecored"
            }
            Self::Oxinit | Self::OlderOxinit => {
                "start it with `hidecore start`. If that does not help, the cgroup of your \
                 `oxinit --user` is not yours: what starts your session has to hand it to you"
            }
            Self::Other => "who starts it has to give it one that belongs to you",
        }
    }
}

/// Has a program begin without what this one says things on, and without its terminal, which
/// would end it when it closes.
fn quietly(command: &mut Command) {
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
}

/// Of the daemon's own surroundings, what a program that it starts beside itself is to have. It
/// has the rest from the user's systemd, which is where the daemon has it from.
const HANDED_ON: [&str; 7] = [
    "PATH",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "LANG",
    crate::qemu::EMULATE,
];

/// What `systemd-run` is told for a service that is gone once its program has ended.
fn transient(name: &str, ends: Duration) -> Vec<OsString> {
    let mut words: Vec<_> = [
        "--quiet".to_owned(),
        "--collect".to_owned(),
        format!("--unit={name}"),
        "--description=hideCore, a whole computer".to_owned(),
        // It says first whether the program can be started at all.
        "--property=Type=exec".to_owned(),
        // The program hears of the end, and what it started does through it.
        "--property=KillMode=mixed".to_owned(),
        format!("--property=TimeoutStopSec={}", ends.as_secs()),
    ]
    .map(OsString::from)
    .into();
    let has = |name: &&str| std::env::var_os(name).is_some();
    let handed = HANDED_ON.iter().filter(|name| has(name));
    words.extend(handed.map(|name| format!("--setenv={name}").into()));
    words.push("--".into());
    words
}

/// A word that systemd is to take as it is: it knows variables.
fn plain(word: &OsStr) -> OsString {
    let bytes = word.as_bytes().iter().flat_map(|byte| match byte {
        b'$' => vec![b'$'; 2],
        byte => vec![*byte],
    });
    OsString::from_vec(bytes.collect())
}

/// Writes the service of an app that no package installed, where it is not so already. One
/// from before the package would take the place of the package's own.
fn put(file: &Path, app: &Path, unit: impl FnOnce() -> io::Result<String>) -> io::Result<()> {
    if app == Path::new(PACKAGED) {
        return match fs::remove_file(file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let unit = unit()?;
    fs::create_dir_all(file.parent().expect("the manager's folder"))?;
    fs::write(file, unit)
}

/// Whether the user's service is that of the app at `app`, and not one of another hideCore
/// on this computer.
pub fn is_of(app: &Path) -> bool {
    let daemon = app.join("bin/hidecored");
    let (file, ours) = match Manager::current() {
        Manager::Oxinit | Manager::OlderOxinit => (oxinit_file(), oxinit_unit(&daemon)),
        Manager::Systemd | Manager::Other => (unit_file(), unit(&daemon)),
    };
    match file.and_then(fs::read_to_string) {
        Ok(unit) => ours.is_ok_and(|ours| runs(&ours).is_some() && runs(&ours) == runs(&unit)),
        Err(_) => app == Path::new(PACKAGED),
    }
}

/// The line of a unit that says what it runs. The rest may be of another version.
fn runs(unit: &str) -> Option<&str> {
    let mut lines = unit.lines();
    lines.find(|line| line.starts_with("ExecStart=") || line.starts_with("exec "))
}

/// The process that listens on oxinit's socket, which keeps messages apart.
fn listener(socket: &Path) -> io::Result<rustix::process::Pid> {
    let kind = SocketType::SEQPACKET;
    let asks = socket_with(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None)?;
    connect(&asks, &SocketAddrUnix::new(socket)?)?;
    Ok(socket_peercred(&asks)?.pid)
}

/// The cgroup around the one that `text` names, which is what `/proc/PID/cgroup` has.
fn beside(text: &str) -> Option<String> {
    let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
    let (around, _) = path.rsplit_once('/')?;
    Some(around.to_owned())
}

/// The cgroup of the service `name`, in one of the slices below `top`. No service's own are
/// looked through.
fn find(top: &Path, name: &str) -> Option<PathBuf> {
    let folder = top.join(name);
    if folder.is_dir() {
        return Some(folder);
    }
    let folders = fs::read_dir(top).ok()?.flatten();
    let mut slices = folders.filter(|entry| {
        entry.file_name().to_string_lossy().ends_with(".slice")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
    });
    slices.find_map(|entry| find(&entry.path(), name))
}

fn config() -> io::Result<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|config| config.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".config")))
        .ok_or_else(|| io::Error::other("no home folder"))
}

fn unit_file() -> io::Result<PathBuf> {
    Ok(config()?.join("systemd/user").join(SERVICE))
}

fn oxinit_file() -> io::Result<PathBuf> {
    Ok(config()?.join("oxinit/user-units/hidecore.toml"))
}

/// The service that runs `daemon`. It has the cgroups of the engine to itself
/// (`Delegate`), and stops the engine itself before the rest is killed. It starts below
/// them, where one can also start after another that was killed (systemd 254).
pub fn unit(daemon: &Path) -> io::Result<String> {
    let daemon = daemon
        .to_str()
        .filter(|path| !path.contains(['"', '\\', '\n']))
        .ok_or_else(|| io::Error::other("systemd cannot run a program from this folder"))?
        // systemd's own expansions.
        .replace('%', "%%")
        .replace('$', "$$");
    Ok(format!(
        "[Unit]\n\
         Description=hideCore, containers without root\n\
         \n\
         [Service]\n\
         ExecStart=\"{daemon}\"\n\
         Delegate=yes\n\
         DelegateSubgroup=daemon\n\
         KillMode=mixed\n\
         TimeoutStopSec=30\n\
         Restart=on-failure\n\
         RestartPreventExitStatus={WRONG_EXIT}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

/// The same for oxinit, whose services have their cgroups to themselves wherever it has its
/// own.
pub fn oxinit_unit(daemon: &Path) -> io::Result<String> {
    let daemon = daemon
        .to_str()
        // Neither of its strings nor of TOML's, which is around it, can one of these be a
        // part as it is.
        .filter(|path| {
            !path.contains(|letter: char| "\"'\\".contains(letter) || letter.is_control())
        })
        .ok_or_else(|| io::Error::other("oxinit cannot run a program from this folder"))?
        .replace('%', "%%");
    Ok(format!(
        "[unit]\n\
         description = \"hideCore, containers without root\"\n\
         \n\
         [service]\n\
         exec     = '\"{daemon}\"'\n\
         subgroup = \"{DAEMON}\"\n\
         restart  = \"on-failure\"\n\
         stop-sec = \"30s\"\n"
    ))
}

/// Whether the oxinit that says this of itself, such as `oxinit 0.2.3`, knows `subgroup`.
fn has_subgroups(said: &str) -> bool {
    let version = said.split_whitespace().last().unwrap_or_default();
    // Of `0.3.0-rc.1` too.
    let version = version.split(['-', '+']).next().unwrap_or_default();
    let numbers: Result<Vec<u32>, _> = version.split('.').map(str::parse).collect();
    numbers.is_ok_and(|numbers| numbers.len() == 3 && numbers[..] >= OXINIT[..])
}

/// Whether `oxctl status` says that a unit runs, or is about to.
fn is_up(said: &str) -> bool {
    let state = said
        .lines()
        .find_map(|line| line.trim().strip_prefix("state "));
    state.is_some_and(|state| matches!(state.trim(), "active" | "activating" | "restarting"))
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    ask("systemctl", args).map(drop)
}

fn oxctl(args: &[&str]) -> io::Result<String> {
    ask("oxctl", args)
}

fn ask(program: &str, args: &[impl AsRef<OsStr>]) -> io::Result<String> {
    let output = Command::new(program)
        .arg("--user")
        .args(args)
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other(format!(
                "hideCore is started by {program}, which is not on your PATH"
            )),
            _ => error,
        })?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.trim().trim_start_matches("oxctl: ");
    Err(io::Error::other(format!("{program}: {said}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_beside_the_daemon() {
        let words = transient("hidecore-computer-work", Duration::from_secs(100));
        let words: Vec<_> = words.iter().map(|word| word.to_str().unwrap()).collect();
        assert!(words.contains(&"--unit=hidecore-computer-work"));
        assert!(words.contains(&"--property=TimeoutStopSec=100"));
        assert!(words.contains(&"--setenv=PATH"));
        assert_eq!(words.last(), Some(&"--"));
        assert_eq!(plain("/home/a$b/%h".as_ref()), "/home/a$$b/%h");
    }

    #[test]
    fn who_has_the_services() {
        let run = tempfile::tempdir().unwrap();
        let user = run.path().join("user/1000");
        fs::create_dir_all(&user).unwrap();
        let current = || Manager::of(run.path(), Some(&user));
        assert_eq!(current(), Manager::Other);
        // elogind has this one too.
        fs::create_dir_all(run.path().join("systemd/users")).unwrap();
        assert_eq!(current(), Manager::Other);
        fs::create_dir(user.join("oxinit")).unwrap();
        fs::write(user.join("oxinit/control.sock"), "").unwrap();
        assert_eq!(current(), Manager::Oxinit);
        assert_eq!(Manager::of(run.path(), None), Manager::Other);
        fs::create_dir(run.path().join("systemd/system")).unwrap();
        assert_eq!(current(), Manager::Systemd);
        assert!(Manager::Systemd.asks_about_login() && !Manager::Oxinit.asks_about_login());
    }

    #[test]
    fn where_nobody_is_known_the_user_hears_what_to_start() {
        let error = Manager::Other
            .start(Path::new("/opt/hidecore"))
            .unwrap_err();
        assert!(error.to_string().contains("/opt/hidecore/bin/hidecored"));
        assert!(!Manager::Other.is_on() && !Manager::Other.has_service().unwrap());
        Manager::Other.stop().unwrap();
        Manager::Other.enable(true).unwrap();
    }

    #[test]
    fn a_service_is_found_in_its_slice() {
        let top = tempfile::tempdir().unwrap();
        let service = top.path().join("app.slice/app-mine.slice").join(SERVICE);
        let other = top.path().join("app.slice/other.service/x.slice");
        fs::create_dir_all(other.join(SERVICE)).unwrap();
        assert_eq!(find(top.path(), SERVICE), None, "another service's");
        fs::create_dir_all(&service).unwrap();
        assert_eq!(find(top.path(), SERVICE), Some(service));
    }

    #[test]
    fn who_listens_where_oxinit_does() {
        use rustix::net::{bind, listen};
        let run = tempfile::tempdir().unwrap();
        let path = run.path().join("control.sock");
        assert!(listener(&path).is_err());
        let kind = SocketType::SEQPACKET;
        let its = socket_with(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap();
        bind(&its, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        listen(&its, 1).unwrap();
        assert_eq!(listener(&path).unwrap(), rustix::process::getpid());
    }

    #[test]
    fn the_services_are_beside_oxinit() {
        let its = "0::/user.slice/user-1000/session-1/init.scope\n";
        let around = beside(its).unwrap();
        assert_eq!(around, "/user.slice/user-1000/session-1");
        assert_eq!(beside("0::/\n").as_deref(), Some(""));
        assert_eq!(beside("1:cpu:/x\n"), None);
    }

    #[test]
    fn which_oxinit_can_have_the_unit() {
        for new in [
            "oxinit 0.2.3\n",
            "oxinit 0.2.10",
            "oxinit 0.3.0-rc.1",
            "oxinit 1.0.0",
        ] {
            assert!(has_subgroups(new), "{new}");
        }
        for old in [
            "oxinit 0.2.2\n",
            "oxinit 0.1.9",
            "oxinit",
            "",
            "usage: oxctl",
        ] {
            assert!(!has_subgroups(old), "{old}");
        }
        let why = Manager::OlderOxinit.problem().unwrap();
        assert!(why.contains("oxinit 0.2.3 or newer"), "{why}");
        assert_eq!(Manager::Oxinit.problem(), None);
        assert!(!Manager::OlderOxinit.asks_about_login());
    }

    #[test]
    fn what_oxctl_says() {
        let said = |state| {
            format!(
                "hidecore (service)\n  description  hideCore\n  state        {state}\n  pid 7\n"
            )
        };
        assert!(is_up(&said("active")) && is_up(&said("restarting")));
        assert!(!is_up(&said("inactive")) && !is_up(&said("failed")) && !is_up(""));
        assert!(!is_up(&said("deactivating")));
    }

    #[test]
    fn the_service() {
        let unit = unit(Path::new("/opt/100% mine/bin/hidecored")).unwrap();
        assert!(unit.contains("\nExecStart=\"/opt/100%% mine/bin/hidecored\"\n"));
        assert!(unit.contains("\nDelegate=yes\n"));
        assert!(unit.contains("\nRestartPreventExitStatus=78\n"));
        assert!(super::unit(Path::new("/a\nb")).is_err());
        // As 0.5.1 wrote it.
        let older = unit.replace("RestartPreventExitStatus=78\n", "");
        assert!(older != unit && runs(&older).is_some() && runs(&older) == runs(&unit));
        let other = super::unit(Path::new("/opt/other/bin/hidecored")).unwrap();
        assert_ne!(runs(&other), runs(&unit));
    }

    /// Whoever changes one changes the other.
    #[test]
    fn the_package_has_the_same_service() {
        let packaged = include_str!("../../../packaging/linux/hidecore.service");
        let daemon = Path::new(PACKAGED).join("bin/hidecored");
        assert_eq!(packaged, unit(&daemon).unwrap());
    }

    #[test]
    fn the_unit_of_oxinit() {
        let unit = oxinit_unit(Path::new("/opt/100% mine/bin/hidecored")).unwrap();
        assert!(unit.contains("\nexec     = '\"/opt/100%% mine/bin/hidecored\"'\n"));
        assert!(runs(&unit).is_some_and(|line| line.contains("100%% mine")));
        for odd in ["/a\nb", "/a'b", "/a\"b", "/a\\b"] {
            assert!(oxinit_unit(Path::new(odd)).is_err(), "{odd}");
        }
    }

    /// Whoever changes one changes the other.
    #[test]
    fn the_package_has_the_same_unit() {
        let packaged = include_str!("../../../packaging/linux/hidecore.toml");
        let daemon = Path::new(PACKAGED).join("bin/hidecored");
        assert_eq!(packaged, oxinit_unit(&daemon).unwrap());
    }
}
