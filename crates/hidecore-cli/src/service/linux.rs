//! `hidecored` as a service of the user's, on Linux (ADR 0028). Who starts it and stops it
//! is a [`Manager`] (ADR 0043).

use std::fs;
use std::io;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use hidecore_client::control::Client;
use hidecore_core::autostart::{Autostart, LEAVE};
use hidecore_core::boxed;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::service::{self, Manager};
use hidecore_core::subids;

use super::{quit_daemon, wait_until_gone};

/// What this kind of computer is called.
pub const COMPUTER: &str = "computer";
/// What the engine runs in.
pub const HOST: &str = "engine";
/// Where the app has Docker's tools.
pub const TOOLS: &str = "docker";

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
    let manager = Manager::current();
    // Another start could be making a new box where this one takes the old one away, or have
    // a daemon that this one would end.
    let alone = fs::File::open(&paths.data_dir).ok();
    if let Some(folder) = &alone
        && folder.try_lock().is_err()
    {
        folder.lock()?;
        if manager.is_on() || Client::is_current(&paths.control_socket) {
            return Ok(());
        }
    }
    match manager {
        // It ends the one it runs by itself.
        Manager::Systemd if manager.is_on() => {}
        // Whoever started it is not known here, and might not do so again.
        Manager::Other => {
            if let Some(client) = Client::connect(&paths.control_socket)? {
                return Err(io::Error::other(format!(
                    "hideCore {} runs, and this is {}: who started that one has to start this one",
                    client.version(),
                    env!("CARGO_PKG_VERSION")
                )));
            }
        }
        // By hand, or by oxinit, which would wait for it: it does not see it end once that
        // has made cgroups of its own.
        _ => drop(quit_daemon(paths)?),
    }
    if !manager.is_on() {
        let launcher = app.join("guest/hidecore-guest");
        manager.free(|left| boxed::clear(&launcher, &paths.data_dir, left))?;
    }
    manager.start(app)?;
    if let Some(problem) = manager.problem() {
        // Nobody else knows whether it runs, for a start that waits for this one.
        Client::wait(&paths.control_socket, Duration::from_secs(30))?;
        println!("{problem}.");
    }
    Ok(())
}

/// Stops the daemon. `false` where none runs.
pub fn stop(paths: &Paths) -> io::Result<bool> {
    let manager = Manager::current();
    if !manager.has_service()? {
        return quit_daemon(paths);
    }
    let on = manager.is_on();
    // As at the start.
    let quit = manager == Manager::Oxinit && quit_daemon(paths)?;
    manager.stop()?;
    // The app would come at login, and start what was stopped.
    Autostart::current(paths).take()?;
    if !on {
        return Ok(quit || quit_daemon(paths)?);
    }
    wait_until_gone(paths)?;
    Ok(on)
}

/// Has the app quit, which may be in the tray, with its program about to go. It does so
/// for one of another version that opens (`instance.rs` there), and this is none.
pub fn close_app(_: &Paths) {
    let Ok(app) = app() else { return };
    // It fails where no app runs.
    let _ = Command::new(app.join("bin/hidecore-ui"))
        .arg(LEAVE)
        .output();
}

/// Whether a daemon that does not answer is to run.
pub fn is_due(_: &Paths) -> bool {
    Manager::current().is_on()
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
    service::is_of(app)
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
    let in_the_files = |why: &str, name: &str| {
        io::Error::other(format!(
            "{why}, so this is for root to do. Add this line to both /etc/subuid and \
             /etc/subgid, then try again:\n\n{name}:{}:{}",
            range.first, range.count
        ))
    };
    let Some(name) = subids::name_of(&etc("passwd"), user) else {
        // `usermod` knows only those in the file.
        let name = std::env::var("USER").unwrap_or_else(|_| user.to_string());
        return Err(in_the_files("your account is not in /etc/passwd", &name));
    };
    // A system made of one image has no program that changes accounts.
    if !Path::new(USERMOD).exists() {
        return Err(in_the_files(&format!("there is no {USERMOD} here"), &name));
    }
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

/// What Kubernetes does not run without, which systemd keeps to itself unless told.
const CPUSET: &str = "cpuset";

/// What has systemd give it, from the next start of the computer on.
const CPUSET_FILE: &str = "/etc/systemd/system/user@.service.d/hidecore.conf";

/// What keeps the computer's own network bridges as they are when a network policy has the
/// kernel load `br_netfilter`: else it would send what goes over them through the computer's
/// firewall, too. The engine's network has a setting of its own, which stays on. Whoever
/// wants it on here sets it after the module is there, as other Docker engines do.
const BRIDGES_FILE: &str = "/etc/modprobe.d/hidecore.conf";

/// Has root let users' services tell which processors their containers get, at once and from
/// every start of the computer on. All that runs as root is what stands here. systemd hands
/// the controller on for as long as it has a use for it itself: a choice of processors, and
/// this one is all that there can be. It is for this session, as the file only holds for the
/// next. Where `br_netfilter` is loaded, somebody else uses it, and it stays theirs.
const GIVE_CPUSET: &str = r#"umask 022 &&
mkdir -p /etc/systemd/system/user@.service.d &&
printf '[Service]\nDelegate=cpuset\n' > /etc/systemd/system/user@.service.d/hidecore.conf &&
{ [ -e /proc/sys/net/bridge ] || { mkdir -p /etc/modprobe.d &&
echo 'install br_netfilter /sbin/modprobe --ignore-install br_netfilter $CMDLINE_OPTS && { for one in /proc/sys/net/bridge/bridge-nf-call-*tables; do echo 0 > $one; done; :; }' > /etc/modprobe.d/hidecore.conf; }; } &&
systemctl daemon-reload &&
systemctl set-property --runtime "user@$1.service" AllowedCPUs=0-8191"#;

/// What of hideCore's is left on the computer that only root can remove.
pub fn left() -> Option<String> {
    let there = [CPUSET_FILE, BRIDGES_FILE].map(Path::new);
    let there: Vec<_> = there.iter().filter(|file| file.exists()).collect();
    (!there.is_empty()).then(|| {
        let there: Vec<_> = there.iter().map(|file| file.to_string_lossy()).collect();
        format!(
            "What Kubernetes asked an administrator for is still there, and does no harm. To \
             remove it: sudo rm {}",
            there.join(" ")
        )
    })
}

/// Removes the files, and leaves what else is in their folders.
const TAKE_CPUSET: &str = r#"rm -f /etc/systemd/system/user@.service.d/hidecore.conf /etc/modprobe.d/hidecore.conf &&
{ rmdir /etc/systemd/system/user@.service.d 2>/dev/null; systemctl daemon-reload; }"#;

/// Once the cluster is gone: offers to take back too what root gave for it. `yes`: there is
/// nobody to ask, and it is only told.
pub fn take_back_kubernetes(yes: bool) -> io::Result<()> {
    println!(
        "What the kernel loaded for Kubernetes, its modules, goes when this computer starts again."
    );
    let Some(left) = left() else { return Ok(()) };
    if yes || !io::stdin().is_terminal() {
        println!("{left}");
        return Ok(());
    }
    print!(
        "What it asked your password for is still there, and does no harm: that services tell \
         which processors they use. Other users of this computer may have Kubernetes by it too.\n\
         Remove it, which asks for your password? [y/N] "
    );
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        return Ok(());
    }
    match as_root(TAKE_CPUSET, &[])? {
        None => println!("It is gone."),
        Some(refused) => println!("{refused}.\n{left}"),
    }
    Ok(())
}

/// Has root run a script of ours, after asking the user on the screen. Says why it did not.
fn as_root(script: &str, args: &[&str]) -> io::Result<Option<String>> {
    let asked = Command::new("pkexec")
        .args(["/bin/sh", "-c", script, "sh"])
        .args(args)
        .stdin(Stdio::null())
        .output();
    match asked {
        Ok(asked) if asked.status.success() => Ok(None),
        Ok(asked) => Ok(Some(format!(
            "it was not changed{}",
            why_not(asked.status.code(), &asked.stderr)
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(Some("there is no pkexec here to ask with".to_owned()))
        }
        Err(error) => Err(error),
    }
}

/// Whether the user's own systemd has the controller, for whoever starts from now on.
fn is_given(user: &str) -> bool {
    let place = format!(
        "/sys/fs/cgroup/user.slice/user-{user}.slice/user@{user}.service/cgroup.controllers"
    );
    let has = std::fs::read_to_string(place).unwrap_or_default();
    has.split_whitespace().any(|name| name == CPUSET)
}

/// Sees to it that the engine can have Kubernetes, which takes root once for each computer,
/// and starts hideCore again if it does. `false` if the user would rather not.
pub fn allow_kubernetes(client: &mut Client, paths: &Paths, yes: bool) -> io::Result<bool> {
    let lacks = |client: &mut Client| match client.ask(&ClientMessage::Status)? {
        ServerMessage::Status(status) => Ok(status.lacking.iter().any(|name| name == CPUSET)),
        _ => Err(io::Error::other("the daemon answered something else")),
    };
    if !lacks(client)? {
        return Ok(true);
    }
    if Manager::current() != Manager::Systemd {
        return Err(io::Error::other(
            "Kubernetes has to tell its containers which processors they may use, and hideCore's \
             cgroup has no cpuset controller. Whoever starts hideCore has to give it that one too",
        ));
    }
    let user = rustix::process::getuid().as_raw().to_string();
    // By an administrator, where nobody could be asked here.
    let given = is_given(&user);
    if given {
        println!(
            "Your services may tell now which processors their containers use, and hideCore has \
             to start again to do it: containers that run now stop, and those with a restart \
             policy come back."
        );
    } else {
        println!(
            "Kubernetes has to tell its containers which processors they may use, and this \
             computer does not let your services do that yet. hideCore can change it with a \
             file, for the services of everyone on this computer: {CPUSET_FILE}\n\
             Another one keeps the computer's own network bridges as they are, whatever a cluster \
             does, unless something uses their firewall already: {BRIDGES_FILE}\n\
             It asks for your password, this once. Then hideCore starts again: containers that \
             run now stop, and those with a restart policy come back."
        );
    }
    if !yes {
        print!("Go on? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            return Ok(false);
        }
    }
    if !given && let Some(refused) = as_root(GIVE_CPUSET, &[&user])? {
        let script = GIVE_CPUSET.replace("$1", &user);
        return Err(io::Error::other(format!(
            "{refused}. Do it yourself as root, then try again:\n\n{script}"
        )));
    }
    // The user's own systemd looks at what it has only as it starts, which stops nothing.
    let again = Command::new("systemctl")
        .args(["--user", "daemon-reexec"])
        .status()?;
    if !again.success() {
        return Err(io::Error::other(format!(
            "systemctl --user daemon-reexec: {again}"
        )));
    }
    Manager::Systemd.start(&app()?)?;
    *client = Client::wait(&paths.control_socket, Duration::from_secs(30))?;
    if lacks(client)? {
        return Err(io::Error::other(
            "it is changed, and holds from the next start of the computer on: restart it, then \
             turn Kubernetes on again",
        ));
    }
    Ok(true)
}

const USERMOD: &str = "/usr/sbin/usermod";

/// What root is asked to run.
fn usermod(name: &str, range: subids::Range) -> Vec<String> {
    let ids = format!("{}-{}", range.first, range.first + range.count - 1);
    let words = [
        USERMOD,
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
