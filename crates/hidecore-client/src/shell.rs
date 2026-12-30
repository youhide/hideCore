//! A shell inside a container or a Linux machine, in the user's own terminal.
//!
//! On macOS a terminal is asked with a `.command` file, a script that it runs
//! in a new window. Elsewhere a terminal is started with the command to run.
//! The user can choose which (`[app] terminal`). Otherwise it is hideTerm when
//! it takes such files, and then whichever the system opens them with. On
//! Linux the system's own choice comes before hideTerm.

use std::io;
use std::path::Path;

use hidecore_core::paths::{Paths, docker_host};

use crate::context;
use crate::docker::Engine;
use crate::remote::Address;

/// How `docker` is told of hideCore's engine, always by name: the current context may be
/// another engine's.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Engines {
    Context,
    /// Its address, where the context is not there: the user took it away, or never let
    /// hideCore make it.
    Address(String),
}

impl Engines {
    fn now(docker_config: &Path, socket: &Path) -> io::Result<Self> {
        // One that is there and cannot be read is for `docker` to complain of.
        if !matches!(context::host(docker_config, context::NAME), Ok(None)) {
            return Ok(Self::Context);
        }
        let address = docker_host(socket);
        if !is_word(&address) {
            // Terminals split words again.
            return Err(io::Error::other(format!(
                "Docker has no context {}: `hidecore start` makes it",
                context::NAME
            )));
        }
        Ok(Self::Address(address))
    }

    fn words(&self) -> [String; 2] {
        match self {
            Self::Context => ["--context", context::NAME].map(str::to_owned),
            Self::Address(address) => ["--host".to_owned(), address.clone()],
        }
    }
}

/// Bash where the image has it, and otherwise the shell nearly all have.
const SHELL: &str = "command -v bash >/dev/null 2>&1 && exec bash; exec sh";

/// Where a shell opens, by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Container(String),
    /// A container of a pod, by its ID, and the pod's name.
    Pod {
        id: String,
        name: String,
    },
    Machine(String),
    /// Another computer, by the user's own `ssh`, which asks there what it has to ask.
    Server(Address),
    /// A container of another computer, the same way.
    There(There),
}

/// A container on another computer, as the `docker` there is told of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct There {
    pub address: Address,
    /// What the user calls that computer.
    pub computer: String,
    /// The engine's socket there: another one may have a container of this name too.
    pub socket: String,
    pub id: String,
    pub name: String,
    /// Its shell. There is none to ask on the way whether it has another.
    pub shell: &'static str,
}

impl There {
    /// Bash where the image has it, and otherwise the shell nearly all have.
    pub(crate) fn find_shell(&mut self, engine: &Engine) {
        const BASH: &str = "/bin/bash";
        self.shell = match engine.has_file(&self.id, BASH) {
            Ok(true) => BASH,
            _ => "sh",
        };
    }
}

impl Place {
    /// What it is called over the terminal, and in the name of a file.
    #[cfg(any(target_os = "macos", all(test, unix)))]
    fn name(&self) -> String {
        match self {
            Self::Container(name) | Self::Machine(name) | Self::Pod { name, .. } => name.clone(),
            Self::Server(address) => address.host().to_owned(),
            Self::There(there) => format!("{} on {}", there.name, there.computer),
        }
    }

    /// Whether it is a name as Docker and hideCore give them.
    fn is_plain(&self) -> bool {
        match self {
            Self::Container(name) | Self::Machine(name) => is_name(name),
            Self::Pod { id, name } => is_name(id) && is_name(name),
            // The shell here, the terminal and the shell there read the words, and none of
            // them has anything to split or to take for its own.
            Self::Server(_) => self
                .command(&Engines::Context)
                .iter()
                .all(|word| is_word(word)),
            Self::There(there) => {
                // The two names go into that of a file.
                is_name(&there.id)
                    && is_name(&there.name)
                    && is_word(&there.computer)
                    && !there.computer.contains('/')
                    && self
                        .command(&Engines::Context)
                        .iter()
                        .all(|word| is_word(word))
            }
        }
    }

    /// The command, whose first word is the program.
    fn command(&self, engine: &Engines) -> Vec<String> {
        match self {
            Self::Container(name) | Self::Pod { id: name, .. } => {
                let exec = ["exec", "--interactive", "--tty", name, "sh", "-c", SHELL];
                let docker = std::iter::once("docker".to_owned());
                let docker = docker.chain(engine.words());
                docker.chain(exec.map(str::to_owned)).collect()
            }
            Self::Machine(name) => vec![hidecore(), "shell".to_owned(), name.clone()],
            Self::Server(address) => {
                let ssh = std::iter::once("ssh".to_owned());
                ssh.chain(address.arguments()).collect()
            }
            Self::There(there) => {
                // What the user has set for a shell of their own on that server is not for this:
                // a command of its own, or ports that another `ssh` has already.
                let ssh = [
                    "ssh",
                    "-t",
                    "-o",
                    "RemoteCommand=none",
                    "-o",
                    "ClearAllForwardings=yes",
                ];
                let host = format!("unix://{}", there.socket);
                let docker = [
                    "docker",
                    "--host",
                    &host,
                    "exec",
                    "--interactive",
                    "--tty",
                    &there.id,
                    there.shell,
                ];
                let words = ssh.map(str::to_owned).into_iter();
                let words = words.chain(there.address.arguments());
                words.chain(docker.map(str::to_owned)).collect()
            }
        }
    }
}

/// A name as Docker and hideCore give them.
fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// A word that means the same to every shell, and to a terminal that splits words again.
fn is_word(word: &str) -> bool {
    let is_plain = |c: char| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '+' | '@' | ':' | '/' | '=')
    };
    !word.is_empty() && word.chars().all(is_plain)
}

/// The `hidecore` that belongs to this program, or else the one on the user's
/// `PATH`.
fn hidecore() -> String {
    let name = format!("hidecore{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(&name));
    beside
        .filter(|program| program.is_file())
        .and_then(|program| program.to_str().map(str::to_owned))
        .unwrap_or(name)
}

/// Opens a shell in `place`. `terminal` is what the user chose.
pub(crate) fn open(place: &Place, paths: &Paths, terminal: Option<&str>) -> io::Result<()> {
    // Docker has no other names, but who took over the VM could say so: this one goes
    // into the name of a file and to terminals that split words again.
    if !place.is_plain() {
        return Err(io::Error::other("this name cannot be given to a terminal"));
    }
    let docker_config = context::docker_config(&std::env::home_dir().unwrap_or_default());
    let engine = match place {
        // Without this, `docker` says why it cannot, in a window that is gone at once.
        Place::Container(_) | Place::Pod { .. } => {
            Engines::now(&docker_config, &paths.docker_socket)?
        }
        Place::Machine(_) | Place::Server(_) | Place::There(_) => Engines::Context,
    };
    system::open(place, &engine, &paths.data_dir, terminal)
}

/// The terminals here that can be asked to run a command, by the names
/// `[app] terminal` takes. Looks at the disk.
pub fn terminals() -> Vec<String> {
    system::terminals()
}

#[cfg(any(target_os = "macos", all(test, unix)))]
mod script {
    use std::path::Path;

    use super::{Engines, Place};

    /// A word as `sh` reads it back, whatever is in it.
    fn quoted(word: &str) -> String {
        format!("'{}'", word.replace('\'', r"'\''"))
    }

    /// What the terminal runs. The user's own `docker` comes before the one
    /// hideCore links in its folder.
    pub fn text(place: &Place, engine: &Engines, data_dir: &Path) -> String {
        let words = place.command(engine);
        let command: Vec<_> = words.iter().map(|word| quoted(word)).collect();
        let command = command.join(" ");
        let bin = quoted(&data_dir.join("bin").display().to_string());
        let title = quoted(&place.name());
        format!(
            "#!/bin/sh\n\
             # Made by hideCore to open a shell. It removes itself.\n\
             rm -f \"$0\"\n\
             PATH=\"$PATH:\"{bin}\n\
             export PATH\n\
             printf '\\033]0;%s\\007' {title}\n\
             exec {command}\n"
        )
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::process::Command;

    use super::{Engines, Place};

    const HIDETERM: &str = "hideTerm";

    /// What an application that runs such files says it opens.
    const COMMAND_FILE: &[u8] = b"com.apple.terminal.shell-script";

    pub fn open(
        place: &Place,
        engine: &Engines,
        data_dir: &Path,
        terminal: Option<&str>,
    ) -> io::Result<()> {
        let folder = data_dir.join("shells");
        fs::create_dir_all(&folder)?;
        // The terminal may show the name.
        let file = folder.join(format!("{}.command", place.name().replace(':', "-")));
        let _ = fs::remove_file(&file);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&file)?
            .write_all(super::script::text(place, engine, data_dir).as_bytes())?;
        let mut open = Command::new("/usr/bin/open");
        match terminal {
            Some(terminal) => {
                open.args(["-a", terminal]);
            }
            None if terminals().iter().any(|name| name == HIDETERM) => {
                open.args(["-a", HIDETERM]);
            }
            None => {}
        }
        let output = open.arg(&file).output()?;
        if output.status.success() {
            return Ok(());
        }
        let _ = fs::remove_file(&file);
        let said = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!("no terminal: {}", said.trim())))
    }

    pub fn terminals() -> Vec<String> {
        let home = std::env::home_dir().map(|home| home.join("Applications"));
        let folders = [
            "/Applications",
            "/Applications/Utilities",
            "/System/Applications/Utilities",
        ];
        let mut names: Vec<_> = folders
            .into_iter()
            .map(std::path::PathBuf::from)
            .chain(home)
            .filter_map(|folder| fs::read_dir(folder).ok())
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|app| app.extension().is_some_and(|extension| extension == "app"))
            .filter(|app| {
                // Text or binary, the name of a type is in it as it is.
                fs::read(app.join("Contents/Info.plist")).is_ok_and(|plist| {
                    let mut windows = plist.windows(COMMAND_FILE.len());
                    windows.any(|window| window == COMMAND_FILE)
                })
            })
            .filter_map(|app| Some(app.file_stem()?.to_str()?.to_owned()))
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup();
        names
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{Engines, Place};

    /// How a system starts the terminal its user chose.
    const SYSTEM_CHOICE: [&str; 2] = ["xdg-terminal-exec", "x-terminal-emulator"];

    /// Terminals, and what each wants before the command to run.
    #[cfg(not(windows))]
    const TERMINALS: [(&str, &[&str]); 11] = [
        ("xdg-terminal-exec", &[]),
        ("x-terminal-emulator", &["-e"]),
        ("ghostty", &["-e"]),
        ("kitty", &[]),
        ("wezterm", &["start", "--"]),
        ("alacritty", &["-e"]),
        ("foot", &[]),
        ("ptyxis", &["--"]),
        ("gnome-terminal", &["--"]),
        ("konsole", &["-e"]),
        ("xterm", &["-e"]),
    ];

    /// The one the user set as the default opens for any program that asks for a window.
    #[cfg(windows)]
    const TERMINALS: [(&str, &[&str]); 0] = [];

    pub fn terminals() -> Vec<String> {
        let hideterm = super::hideterm::program().map(|_| super::hideterm::NAME.to_owned());
        let path = std::env::var_os("PATH").unwrap_or_default();
        let folders: Vec<_> = std::env::split_paths(&path).collect();
        TERMINALS
            .iter()
            // What stands for the system's choice is not one of its own.
            .filter(|(name, _)| !SYSTEM_CHOICE.contains(name))
            .filter(|(name, _)| folders.iter().any(|folder| folder.join(name).is_file()))
            .map(|(name, _)| (*name).to_owned())
            .chain(hideterm)
            .collect()
    }

    pub fn open(
        place: &Place,
        engine: &Engines,
        data_dir: &Path,
        terminal: Option<&str>,
    ) -> io::Result<()> {
        // The user's own `docker` comes before the one in hideCore's folder.
        let mut path = std::env::var_os("PATH").unwrap_or_default();
        let bin = data_dir.join("bin");
        if let Ok(longer) = std::env::join_paths(std::env::split_paths(&path).chain([bin])) {
            path = longer;
        }
        let hideterm = || Some((super::hideterm::program()?.into_os_string(), &["-e"][..]));
        let Some(terminal) = terminal else {
            // The system's choice comes first, and then hideTerm.
            let named = TERMINALS.map(|(name, before)| (OsString::from(name), before));
            let (system, others): (Vec<_>, Vec<_>) = named
                .into_iter()
                .partition(|(name, _)| SYSTEM_CHOICE.iter().any(|one| *one == name));
            // Windows always has its own: before it, hideTerm would never have a turn.
            #[cfg(windows)]
            if hideterm().is_none() {
                return window(place, engine, &path);
            }
            let all: Vec<_> = system.into_iter().chain(hideterm()).chain(others).collect();
            return start(&all, place, engine, &path);
        };
        if terminal.eq_ignore_ascii_case(super::hideterm::NAME) {
            let Some(hideterm) = hideterm() else {
                return Err(io::Error::other(
                    "no hideTerm that opens shells was found: it takes 0.1.18 or newer, from its \
                     installer or package",
                ));
            };
            return start(&[hideterm], place, engine, &path);
        }
        // One nobody here knows is asked as most are.
        let known = TERMINALS.iter().find(|(name, _)| *name == terminal);
        let chosen = known.map_or((terminal, &["-e"][..]), |(name, before)| (name, *before));
        start(&[(chosen.0.into(), chosen.1)], place, engine, &path).map_err(|error| {
            match error.kind() {
                io::ErrorKind::NotFound => io::Error::other(format!("{terminal} was not found")),
                _ => error,
            }
        })
    }

    /// Starts the first of `terminals` that there is on `path`.
    pub fn start(
        terminals: &[(OsString, &[&str])],
        place: &Place,
        engine: &Engines,
        path: &OsStr,
    ) -> io::Result<()> {
        // A terminal that is open already runs the command with the `PATH` it
        // has itself, so the program goes by its full path.
        let words = place.command(engine);
        let (program, arguments) = found(&words, path);
        for (terminal, before) in terminals {
            let mut command = Command::new(terminal);
            apart(&mut command);
            let started = command
                .args(*before)
                .arg(&program)
                .args(arguments)
                .env("PATH", path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match started {
                Ok(mut terminal) => {
                    // It stays for as long as the shell does.
                    std::thread::spawn(move || terminal.wait());
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no terminal was found",
        ))
    }

    /// The program of `words` by its full path, as `path` has it, and what follows.
    fn found<'a>(words: &'a [String], path: &OsStr) -> (PathBuf, &'a [String]) {
        let (program, arguments) = words.split_first().expect("a command has a program");
        let name = match Path::new(program).extension() {
            None => format!("{program}{}", std::env::consts::EXE_SUFFIX),
            Some(_) => program.clone(),
        };
        // One that has a path already is found as it is.
        let found = std::env::split_paths(path)
            .map(|folder| folder.join(&name))
            .find(|program| program.is_file())
            .unwrap_or_else(|| name.into());
        (found, arguments)
    }

    /// The shell in a window as Windows opens them.
    #[cfg(windows)]
    fn window(place: &Place, engine: &Engines, path: &OsStr) -> io::Result<()> {
        let words = place.command(engine);
        let (program, arguments) = found(&words, path);
        let arguments: Vec<_> = arguments.iter().map(OsStr::new).collect();
        let more = vec![("PATH".into(), path.to_owned())];
        hidecore_platform::windows::window::open("hideCore", &program, &arguments, more).map_err(
            |error| match error.kind() {
                io::ErrorKind::NotFound => {
                    io::Error::other(format!("{} was not found", program.display()))
                }
                _ => error,
            },
        )
    }

    /// The terminal may go on as an application of its own: what ends this
    /// one must not end it.
    #[cfg(unix)]
    fn apart(command: &mut Command) {
        std::os::unix::process::CommandExt::process_group(command, 0);
    }

    #[cfg(windows)]
    fn apart(command: &mut Command) {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        std::os::windows::process::CommandExt::creation_flags(command, CREATE_NEW_PROCESS_GROUP);
    }
}

/// hideTerm runs a command that follows `-e` since 0.1.18. An older one
/// opens a window and stays, also when it is asked for its version: so the
/// version comes from whoever installed it, and one that nobody knows the
/// version of is left alone.
#[cfg(not(target_os = "macos"))]
mod hideterm {
    use std::path::PathBuf;

    pub const NAME: &str = "hideTerm";

    /// Where a hideTerm is that runs commands.
    pub fn program() -> Option<PathBuf> {
        let (version, program) = installed()?;
        (runs_commands(&version) && program.is_file()).then_some(program)
    }

    pub fn runs_commands(version: &str) -> bool {
        // What comes before a release is after a `~` in an rpm.
        semver::Version::parse(&version.trim().replace('~', "-"))
            .is_ok_and(|version| version >= semver::Version::new(0, 1, 18))
    }

    /// From its .deb or .rpm.
    #[cfg(unix)]
    fn installed() -> Option<(String, PathBuf)> {
        let program = PathBuf::from("/usr/bin/hideterm");
        if !program.is_file() {
            return None;
        }
        let ask = |manager: &str, args: &[&str]| {
            let output = std::process::Command::new(manager)
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()
                .ok()?;
            let version = String::from_utf8(output.stdout).ok()?;
            (output.status.success() && !version.trim().is_empty()).then_some(version)
        };
        let version = ask(
            "dpkg-query",
            &["--show", "--showformat=${Version}", "hideterm"],
        )
        .or_else(|| ask("rpm", &["--query", "--queryformat=%{VERSION}", "hideterm"]))?;
        Some((version, program))
    }

    /// From its uninstall entry, which its installer writes for the user.
    #[cfg(windows)]
    fn installed() -> Option<(String, PathBuf)> {
        const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{CA12B98E-CCC3-4D6F-B6C3-B1A2CD0146C2}_is1";
        let entry = windows_registry::CURRENT_USER.open(ENTRY).ok()?;
        let version = entry.get_string("DisplayVersion").ok()?;
        let folder = entry.get_string("InstallLocation").ok()?;
        Some((version, PathBuf::from(folder).join("hideterm.exe")))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Command;

    use super::*;

    /// A folder with a `docker` that writes down what it was asked.
    fn fake_docker(name: &str) -> (PathBuf, PathBuf) {
        let folder = std::env::temp_dir().join(format!("hidecore-{name}-{}", std::process::id()));
        let bin = folder.join("data's").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let docker = bin.join("docker");
        let asked = folder.join("asked");
        let script = format!(
            "#!/bin/sh\nfor word; do echo \"$word\"; done > '{0}.new'\nmv '{0}.new' '{0}'\n",
            asked.display()
        );
        std::fs::write(&docker, script).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A PATH without this machine's own `docker`, which would come first.
        let tools = folder.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        for tool in ["rm", "mv", "env"] {
            let mut places = ["/usr/bin", "/bin"]
                .iter()
                .map(|dir| Path::new(dir).join(tool));
            let place = places.find(|place| place.exists()).unwrap();
            std::os::unix::fs::symlink(place, tools.join(tool)).unwrap();
        }
        (folder, asked)
    }

    #[test]
    fn the_script_asks_docker_and_goes() {
        let (folder, asked) = fake_docker("script");
        let place = Place::Container("shop-web-1".to_owned());
        let script = folder.join("it's.command");
        std::fs::write(
            &script,
            script::text(&place, &Engines::Context, &folder.join("data's")),
        )
        .unwrap();
        let output = Command::new("/bin/sh")
            .arg(&script)
            .env("PATH", folder.join("tools"))
            .output()
            .unwrap();
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(output.stdout, b"\x1b]0;shop-web-1\x07");
        let asked = std::fs::read_to_string(asked).unwrap();
        let words: Vec<_> = asked.lines().collect();
        assert_eq!(words, place.command(&Engines::Context)[1..]);
        assert_eq!(words[..2], ["--context", "hidecore"]);
        assert!(!script.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// The user took it away, or hideCore was never told to make it.
    #[test]
    fn without_the_context_the_address_leads_there() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path();
        let socket = Path::new("/home/ana/.hidecore/run/docker.sock");
        let engine = Engines::now(config, socket).unwrap();
        let web = Place::Pod {
            id: "c0ffee".to_owned(),
            name: "web-5d".to_owned(),
        };
        assert_eq!(
            web.command(&engine)[..4],
            [
                "docker",
                "--host",
                "unix:///home/ana/.hidecore/run/docker.sock",
                "exec"
            ]
        );
        // One that a terminal would split leads nowhere, which is said before one opens.
        let error = Engines::now(config, Path::new("/home/ana b/docker.sock")).unwrap_err();
        assert!(error.to_string().contains("hidecore start"), "{error}");

        context::install(config, socket).unwrap();
        let engine = Engines::now(config, socket).unwrap();
        assert_eq!(web.command(&engine)[1..3], ["--context", "hidecore"]);
    }

    #[test]
    fn a_name_that_is_none_opens_nothing() {
        let pod = |id: &str, name: &str| Place::Pod {
            id: id.to_owned(),
            name: name.to_owned(),
        };
        assert!(pod("c0ffee", "web-5d").is_plain());
        assert_eq!(
            pod("c0ffee", "web-5d").command(&Engines::Context)[6],
            "c0ffee"
        );
        assert!(!pod("c0ffee", "../x").is_plain() && !pod("-it", "web").is_plain());
        for name in ["shop-web-1", "a.b_c", "0x"] {
            assert!(Place::Container(name.to_owned()).is_plain(), "{name}");
        }
        let paths = Paths::for_home(Path::new("/nowhere"));
        for name in ["", "-it", "../x", "a/b", "a b", "a&calc", "é", ".x"] {
            let place = Place::Container(name.to_owned());
            let error = open(&place, &paths, None).unwrap_err();
            assert!(error.to_string().contains("cannot be given"), "{name}");
        }
    }

    #[test]
    fn another_computer_is_reached_by_the_user_s_ssh() {
        let of = |address: &str| Place::Server(Address::parse(address).unwrap());
        let place = of("ssh://ana@nas:2222/run/user/1000/docker.sock");
        let words = place.command(&Engines::Context);
        assert_eq!(words[0], "ssh");
        // The computer's name is no option, and nothing is run there.
        assert_eq!(words[words.len() - 2], "--");
        assert!(words.last().unwrap().ends_with("nas"), "{words:?}");
        assert!(place.is_plain());
        assert!(of("ssh://[fe80::1]").is_plain());
    }

    #[test]
    fn no_shell_can_split_the_words_for_another_computer() {
        let there = There {
            address: Address::parse("ssh://ana@nas:2222").unwrap(),
            computer: "nas".to_owned(),
            socket: "/run/user/1000/docker.sock".to_owned(),
            id: "c0ffee".to_owned(),
            name: "shop-web-1".to_owned(),
            shell: "/bin/bash",
        };
        let place = Place::There(there.clone());
        assert!(place.is_plain());
        let words = place.command(&Engines::Context);
        let host = words.iter().position(|word| word == "--").unwrap() + 1;
        assert_eq!(
            words[host..].join(" "),
            "nas docker --host unix:///run/user/1000/docker.sock exec --interactive --tty c0ffee \
             /bin/bash"
        );
        // A shell that gets them in one string has the same words again.
        let output = Command::new("sh")
            .args(["-c", &format!("printf '%s\\n' {}", words.join(" "))])
            .output()
            .unwrap();
        let read = String::from_utf8(output.stdout).unwrap();
        assert_eq!(read.lines().collect::<Vec<_>>(), words);

        let others = [
            There {
                id: "-it".into(),
                ..there.clone()
            },
            There {
                id: "a b".into(),
                ..there.clone()
            },
            There {
                name: "a;b".into(),
                ..there.clone()
            },
            There {
                computer: "$(x)".into(),
                ..there.clone()
            },
            There {
                computer: "../x".into(),
                ..there.clone()
            },
            There {
                socket: "/run/a b".into(),
                ..there.clone()
            },
        ];
        for other in others {
            assert!(!Place::There(other.clone()).is_plain(), "{other:?}");
        }
    }

    #[test]
    fn a_machine_has_a_shell_of_hidecore() {
        let words = Place::Machine("dev".to_owned()).command(&Engines::Context);
        assert!(words[0].ends_with("hidecore"), "{words:?}");
        assert_eq!(words[1..], ["shell", "dev"]);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn only_a_hideterm_known_to_run_commands() {
        use super::hideterm::runs_commands;
        assert!(runs_commands("0.1.18"));
        assert!(runs_commands("0.2.0~beta.1\n"));
        assert!(!runs_commands("0.1.17"));
        assert!(!runs_commands("0.1.18~beta.1"));
        assert!(!runs_commands("0.1.18 or so"));
        assert!(!runs_commands(""));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_first_terminal_there_is() {
        let (folder, asked) = fake_docker("terminal");
        let path = [folder.join("tools"), folder.join("data's").join("bin")];
        let path = std::env::join_paths(path).unwrap();
        // Without a `PATH`, as in a terminal that has another one.
        let env = ("env".into(), &["-u", "PATH"][..]);
        let none = ("no-such-terminal".into(), &["-e"][..]);
        let db = Place::Container("db".to_owned());
        system::start(&[none.clone(), env], &db, &Engines::Context, &path).unwrap();
        let begun = std::time::Instant::now();
        while !asked.exists() {
            assert!(begun.elapsed().as_secs() < 5, "docker was never asked");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let words = std::fs::read_to_string(&asked).unwrap();
        assert_eq!(words.lines().nth(5), Some("db"));
        let none = system::start(&[none], &db, &Engines::Context, &path);
        assert_eq!(none.unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
