//! `hidecored` as a service of the user's systemd (ADR 0028).

use std::fs;
use std::io;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hidecore_core::autostart::Autostart;
use hidecore_core::paths::Paths;
use hidecore_core::subids;
use hidecore_core::{boxed, cgroups};

use super::{quit_daemon, wait_until_gone};

/// What this kind of computer is called.
pub const COMPUTER: &str = "computer";
/// What the engine runs in.
pub const HOST: &str = "engine";
/// Where the app has Docker's tools.
pub const TOOLS: &str = "docker";

const SERVICE: &str = "hidecore.service";

/// Where a package puts hideCore, with a service and a profile of its own.
const PACKAGED: &str = "/usr/lib/hidecore";

/// What the box's launcher ends with where AppArmor does not know it.
const NO_PROFILE: i32 = 3;

/// The folder hideCore is in: its programs in `bin`, the guest in `guest`.
pub fn app() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let app = exe.parent().and_then(Path::parent);
    let whole = app.filter(|app| app.join("guest/hidecore-guest").is_file());
    whole.map(Path::to_path_buf).ok_or_else(|| {
        io::Error::other(
            "not in hideCore's folder: run the app's own hidecore \
             (scripts/bundle-linux.sh builds one), or run hidecored yourself",
        )
    })
}

/// Starts this app's daemon, in the place of one of another version.
pub fn start(paths: &Paths, app: &Path) -> io::Result<()> {
    allow_a_box(&app.join("guest/hidecore-guest"))?;
    // One that somebody runs by hand.
    if !is_on() {
        quit_daemon(paths)?;
    }
    let file = unit_file()?;
    if app == Path::new(PACKAGED) {
        // One from before the package would take the place of its own.
        match fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    } else {
        fs::create_dir_all(file.parent().expect("systemd's folder"))?;
        fs::write(&file, unit(&app.join("bin/hidecored"))?)?;
    }
    systemctl(&["daemon-reload"])?;
    // Another start could be making a new box where this one takes the old one away.
    let _alone = match fs::File::open(&paths.data_dir) {
        Ok(folder) => folder.lock().map(|()| Some(folder))?,
        Err(_) => None,
    };
    if !is_on() {
        free_the_service(paths, app)?;
    }
    // Whether it starts at login too, it sees to itself (ADR 0035).
    systemctl(&["restart", SERVICE])
}

/// Takes away what a daemon that was killed left in the service's cgroup. Nothing can start
/// there while it hands controllers on to others, and a systemd before 258 cannot remove
/// those that a machine's system made: they belong to its users.
fn free_the_service(paths: &Paths, app: &Path) -> io::Result<()> {
    let Some(service) = own_cgroups()?.and_then(|top| find(&top, SERVICE)) else {
        return Ok(());
    };
    let left = service.join(boxed::CGROUP);
    // Whatever runs there is systemd's to end first.
    if !left.exists() || !cgroups::is_empty(&service)? {
        return Ok(());
    }
    // It may be about to try once more.
    systemctl(&["stop", SERVICE])?;
    boxed::clear(&app.join("guest/hidecore-guest"), &paths.data_dir, &left)?;
    // It gave up after a few tries, and would count this one too.
    let _ = systemctl(&["reset-failed", SERVICE]);
    Ok(())
}

/// The cgroup that systemd keeps all of this user's services in.
fn own_cgroups() -> io::Result<Option<PathBuf>> {
    let output = Command::new("systemctl")
        .args(["--user", "show", "--property=ControlGroup", "--value"])
        .output()?;
    let path = String::from_utf8_lossy(&output.stdout);
    let path = path.trim().trim_start_matches('/');
    Ok((output.status.success() && !path.is_empty())
        .then(|| Path::new("/sys/fs/cgroup").join(path)))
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

/// Stops the daemon. `false` where none runs.
pub fn stop(paths: &Paths) -> io::Result<bool> {
    let file = unit_file()?;
    let packaged = Path::new("/usr/lib/systemd/user").join(SERVICE).exists();
    if !file.exists() && !packaged {
        return quit_daemon(paths);
    }
    let on = is_on();
    systemctl(&["disable", "--quiet", "--now", SERVICE])?;
    if file.exists() {
        fs::remove_file(file)?;
    }
    // The app would come at login, and start what was stopped.
    Autostart::current(paths).take()?;
    if !on {
        return quit_daemon(paths);
    }
    systemctl(&["daemon-reload"])?;
    wait_until_gone(paths)?;
    Ok(on)
}

/// Has the app quit, which may be in the tray, with its program about to go. It does so
/// for one of another version that opens (`instance.rs` there), and this is none.
pub fn close_app(_: &Paths) {
    const APP: [&str; 4] = [
        "io.github.youhide.hidecore",
        "/io/github/youhide/hidecore",
        "io.github.youhide.hidecore.App",
        "Open",
    ];
    // It fails where no app runs.
    let _ = Command::new("busctl")
        .args([
            "--user",
            "--quiet",
            "--auto-start=no",
            "--timeout=5",
            "call",
        ])
        .args(APP)
        .args(["s", "none"])
        .output();
}

/// Whether a daemon that does not answer is to run.
pub fn is_due(_: &Paths) -> bool {
    is_on()
}

/// Whether systemd keeps the daemon running.
fn is_on() -> bool {
    let asked = Command::new("systemctl")
        .args(["--user", "--quiet", "is-active", SERVICE])
        .status();
    asked.is_ok_and(|status| status.success())
}

/// Opens a file in the user's editor and waits.
pub fn editor() -> Command {
    // Debian's name for whichever is there; others have `vi`.
    let found = ["/usr/bin/sensible-editor", "/usr/bin/nano"]
        .into_iter()
        .find(|editor| Path::new(editor).exists());
    Command::new(found.unwrap_or("vi"))
}

/// What `hidecore delete` deletes.
pub struct Data(PathBuf);

impl Data {
    #[expect(clippy::unnecessary_wraps, reason = "as on Windows")]
    pub fn of(paths: &Paths) -> io::Result<Self> {
        Ok(Self(paths.data_dir.clone()))
    }

    /// Where it is, for who is asked.
    pub fn place(&self) -> String {
        self.0.display().to_string()
    }

    /// Deletes the data folder. Files in it belong to the users of containers,
    /// which only the box's launcher may touch.
    pub fn remove(&self) -> io::Result<()> {
        let folder = &self.0;
        if !folder.exists() {
            return Ok(());
        }
        let status = Command::new(app()?.join("guest/hidecore-guest"))
            .arg("box-delete")
            .arg(folder)
            .status()?;
        if status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "{} could not be deleted",
            folder.display()
        )))
    }
}

/// Deletes what is in the data folder and not the user's: the unpacked system, the
/// logs, and the copy of itself that an AppImage keeps there, if that is what
/// runs (hidecore-appimage). hideCore has stopped.
pub fn tidy(paths: &Paths) -> io::Result<()> {
    let folder = &paths.data_dir;
    let copy = folder.join("app");
    let from_copy = copy
        .canonicalize()
        .is_ok_and(|copy| app().is_ok_and(|app| app == copy));
    let link = folder.join("bin/hidecore");
    if from_copy && fs::read_link(&link).is_ok_and(|program| program.starts_with(&copy)) {
        fs::remove_file(link)?;
    }
    let ours = ["guest", "logs", "run"].map(|name| folder.join(name));
    for folder in ours.into_iter().chain(from_copy.then_some(copy)) {
        match fs::remove_dir_all(folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    // Unless there is something of the user's in it.
    let _ = fs::remove_dir(folder.join("bin"));
    Ok(())
}

/// Whether the user's service is this app's, and not one of another hideCore on
/// this computer.
pub fn is_ours(app: &Path) -> bool {
    match unit_file().and_then(fs::read_to_string) {
        Ok(unit) => self::unit(&app.join("bin/hidecored")).is_ok_and(|ours| ours == unit),
        Err(_) => app == Path::new(PACKAGED),
    }
}

/// Makes sure that this user can have a box, before a service tries. Where
/// AppArmor keeps it from programs it does not know, as on Ubuntu, a package has
/// brought a profile; without one the user is asked for it, once.
fn allow_a_box(launcher: &Path) -> io::Result<()> {
    let try_one = || Command::new(launcher).arg("box-check").output();
    let tried = try_one()?;
    if tried.status.success() {
        return Ok(());
    }
    if tried.status.code() == Some(NO_PROFILE) {
        add_profile(launcher)?;
        if try_one()?.status.success() {
            return Ok(());
        }
    }
    let said = String::from_utf8_lossy(&tried.stderr).into_owned();
    let why = said.lines().find_map(|line| line.split_once(": box: "));
    Err(io::Error::other(why.map_or_else(
        || "this computer does not let hideCore make its namespaces".to_owned(),
        |(_, why)| why.to_owned(),
    )))
}

/// Has root put a profile in place. All that runs as root is what stands here.
fn add_profile(launcher: &Path) -> io::Result<()> {
    const INSTALL: &str = r#"umask 022 && cat > "$1" && apparmor_parser -r "$1""#;
    let user = rustix::process::getuid().as_raw();
    let file = format!("/etc/apparmor.d/hidecore-{user}");
    let profile = profile(&format!("hidecore-{user}"), launcher)?;
    let by_hand =
        format!("As root, write this to {file} and run `apparmor_parser -r {file}`:\n\n{profile}");
    let asked = Command::new("pkexec")
        .args(["/bin/sh", "-c", INSTALL, "sh", &file])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut asked = match asked {
        Ok(asked) => asked,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::other(format!(
                "AppArmor has to know hideCore first, and there is no pkexec to ask with. {by_hand}"
            )));
        }
        Err(error) => return Err(error),
    };
    println!(
        "AppArmor lets only programs it knows make namespaces, which hideCore runs Docker in. \
         Adding hideCore asks for your password, this once."
    );
    let mut told = asked.stdin.take().expect("piped");
    // Who says no reads nothing.
    let _ = told.write_all(profile.as_bytes());
    drop(told);
    let asked = asked.wait_with_output()?;
    if asked.status.success() {
        return Ok(());
    }
    let refused = format!(
        "AppArmor does not know hideCore, so Docker cannot run{}. Start it again to be asked again",
        why_not(asked.status.code(), &asked.stderr)
    );
    // Over ssh there may be nobody who can ask.
    Err(io::Error::other(if io::stdout().is_terminal() {
        format!("{refused}, or do it yourself. {by_hand}")
    } else {
        format!("{refused}.")
    }))
}

/// Has root set user IDs aside for machines, which it asks for once (ADR 0031).
/// They stay when hideCore goes: files elsewhere could be theirs.
pub fn set_ids_aside(paths: &Paths) -> io::Result<()> {
    let etc = |file: &str| fs::read_to_string(Path::new("/etc").join(file)).unwrap_or_default();
    let user = rustix::process::getuid().as_raw();
    // The new range is the largest: which one the containers have must be written
    // down before it is there.
    match subids::keep(Path::new("/etc"), user, &paths.data_dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let range = subids::wanted(&etc("subuid"), &etc("subgid"))
        .ok_or_else(|| io::Error::other("this computer has no user IDs left to set aside"))?;
    let Some(name) = subids::name_of(&etc("passwd"), user) else {
        // `usermod` knows only those in the file.
        let name = std::env::var("USER").unwrap_or_else(|_| user.to_string());
        return Err(io::Error::other(format!(
            "your account is not in /etc/passwd, so this is for root to do. Add this line to both \
             /etc/subuid and /etc/subgid, then try again:\n\n{name}:{}:{}",
            range.first, range.count
        )));
    };
    let command = usermod(&name, range);
    let by_hand = format!("sudo {}", command.join(" "));
    let asked = Command::new("pkexec")
        .args(&command)
        .stdin(Stdio::null())
        .output();
    match asked {
        Ok(asked) if asked.status.success() => Ok(()),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        asked => Err(io::Error::other(format!(
            "{}. Do it yourself, then try again:\n\n{by_hand}",
            match asked {
                Ok(asked) => format!(
                    "no user IDs were set aside{}",
                    why_not(asked.status.code(), &asked.stderr)
                ),
                Err(_) => "there is no pkexec here to ask with".to_owned(),
            }
        ))),
    }
}

/// What to say of a refused `pkexec`, after what did not happen. Nothing where the user
/// closed the question: they know.
fn why_not(code: Option<i32>, stderr: &[u8]) -> String {
    const DISMISSED: i32 = 126;
    let said = String::from_utf8_lossy(stderr);
    let last = said.lines().map(str::trim).rfind(|line| !line.is_empty());
    match last {
        Some(last) if code != Some(DISMISSED) => {
            let last = last.trim_start_matches("Error executing command as another user: ");
            format!(" ({})", last.trim_end_matches('.'))
        }
        _ => String::new(),
    }
}

/// What root is asked to run.
fn usermod(name: &str, range: subids::Range) -> Vec<String> {
    let ids = format!("{}-{}", range.first, range.first + range.count - 1);
    let words = [
        "/usr/sbin/usermod",
        "--add-subuids",
        &ids,
        "--add-subgids",
        &ids,
        "--",
        name,
    ];
    words.map(str::to_owned).to_vec()
}

/// A profile that confines nothing and lets `launcher` make user namespaces.
fn profile(name: &str, launcher: &Path) -> io::Result<String> {
    let path = launcher
        .to_str()
        .filter(|path| !path.contains(|letter: char| letter.is_control() || letter == '"'))
        .ok_or_else(|| io::Error::other("AppArmor cannot name this folder: move hideCore"))?;
    let mut escaped = String::new();
    for letter in path.chars() {
        // A pattern, otherwise.
        if "\\*?[]{}^".contains(letter) {
            escaped.push('\\');
        }
        escaped.push(letter);
    }
    Ok(format!(
        "# Lets hideCore's box make its namespaces. It confines nothing.\n\
         abi <abi/4.0>,\n\
         include <tunables/global>\n\
         \n\
         profile {name} \"{escaped}\" flags=(unconfined) {{\n  \
           userns,\n\
         }}\n"
    ))
}

fn unit_file() -> io::Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|config| config.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".config")))
        .ok_or_else(|| io::Error::other("no home folder"))?;
    Ok(config.join("systemd/user").join(SERVICE))
}

/// The service that runs `daemon`. It has the cgroups of the engine to itself
/// (`Delegate`), and stops the engine itself before the rest is killed. It starts below
/// them, where one can also start after another that was killed (systemd 254).
fn unit(daemon: &Path) -> io::Result<String> {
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
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let output = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other(
                "hideCore is a service of systemd, which this computer does not have",
            ),
            _ => error,
        })?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!("systemctl: {}", said.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_question_needs_no_reason() {
        let pkexec = "Error executing command as another user: ";
        let said = format!("{pkexec}Request dismissed\n");
        assert_eq!(why_not(Some(126), said.as_bytes()), "");
        let said = format!("{pkexec}No authentication agent found.\n\n");
        assert_eq!(
            why_not(Some(127), said.as_bytes()),
            " (No authentication agent found)"
        );
        let said = "usermod: cannot lock /etc/subuid; try again later.\n";
        let why = " (usermod: cannot lock /etc/subuid; try again later)";
        assert_eq!(why_not(Some(1), said.as_bytes()), why);
        assert_eq!(why_not(None, b""), "");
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
    fn the_service() {
        let unit = unit(Path::new("/opt/100% mine/bin/hidecored")).unwrap();
        assert!(unit.contains("\nExecStart=\"/opt/100%% mine/bin/hidecored\"\n"));
        assert!(unit.contains("\nDelegate=yes\n"));
        assert!(super::unit(Path::new("/a\nb")).is_err());
    }

    /// Whoever changes one changes the other.
    #[test]
    fn the_package_has_the_same_service() {
        let packaged = include_str!("../../../../packaging/linux/hidecore.service");
        let daemon = Path::new(PACKAGED).join("bin/hidecored");
        assert_eq!(packaged, unit(&daemon).unwrap());
    }

    /// Also of who has no message bus, as on a server.
    #[test]
    fn a_package_that_goes_has_everyone_leave() {
        let folder = tempfile::tempdir().unwrap();
        let (run, homes) = (folder.path().join("run"), folder.path().join("home"));
        for (user, socket, data) in [
            ("bus", "bus", true),
            ("server", "systemd/private", true),
            ("other", "systemd/private", false),
        ] {
            let socket = run.join(user).join(socket);
            fs::create_dir_all(socket.parent().unwrap()).unwrap();
            // It stays there without its listener.
            std::os::unix::net::UnixListener::bind(socket).unwrap();
            let home = homes.join(user);
            fs::create_dir_all(if data { home.join(".hidecore") } else { home }).unwrap();
        }
        let script = include_str!("../../../../packaging/linux/leave.sh");
        let script = script.replace("/run/user", run.to_str().unwrap());
        let stand_ins = format!(
            "id() {{ echo \"$2\"; }}\n\
             getent() {{ echo \"$2:x:1:1::{}/$2:/bin/sh\"; }}\n\
             runuser() {{ echo \"$2: $8 $9\"; false; }}\n",
            homes.display()
        );
        let ran = Command::new("sh")
            .args(["-e", "-c", &(stand_ins + &script)])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stdout).unwrap();
        assert_eq!(said, "server: /usr/lib/hidecore/bin/hidecore leave\n");
    }

    #[test]
    fn what_root_is_asked_for() {
        let range = subids::wanted("ana:100000:65536\n", "").unwrap();
        assert_eq!(
            usermod("ana", range).join(" "),
            "/usr/sbin/usermod --add-subuids 1048576-5242879 --add-subgids 1048576-5242879 -- ana"
        );
    }

    #[test]
    fn a_profile_for_one_program() {
        let profile = profile("hidecore-7", Path::new("/home/ana/a [b]/x")).unwrap();
        let line = r#"profile hidecore-7 "/home/ana/a \[b\]/x" flags=(unconfined) {"#;
        assert!(profile.contains(line), "{profile}");
        assert!(super::profile("x", Path::new("/a\nb")).is_err());
        assert!(super::profile("x", Path::new("/a\"b")).is_err());
    }
}
