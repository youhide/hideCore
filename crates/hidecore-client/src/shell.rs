//! A shell inside a container, in the user's own terminal.
//!
//! On macOS a terminal is asked with a `.command` file, a script that it runs
//! in a new window. Elsewhere a terminal is started with the command to run.
//! The user can choose which (`[app] terminal`). Otherwise it is hideTerm when
//! it takes such files, and then whichever the system opens them with.

use std::io;
use std::path::Path;

/// hideCore's Docker context, always named: the current one may be another
/// engine's.
const CONTEXT: &str = "hidecore";

/// Bash where the image has it, and otherwise the shell nearly all have.
const SHELL: &str = "command -v bash >/dev/null 2>&1 && exec bash; exec sh";

/// The command, whose first word is the program.
fn command(container: &str) -> [&str; 10] {
    [
        "docker",
        "--context",
        CONTEXT,
        "exec",
        "--interactive",
        "--tty",
        container,
        "sh",
        "-c",
        SHELL,
    ]
}

/// Opens a shell in `container`, by its name. `data_dir` is hideCore's, and
/// `terminal` what the user chose.
pub(crate) fn open(container: &str, data_dir: &Path, terminal: Option<&str>) -> io::Result<()> {
    system::open(container, data_dir, terminal)
}

/// The terminals here that can be asked to run a command, by the names
/// `[app] terminal` takes. Looks at the disk.
pub fn terminals() -> Vec<String> {
    system::terminals()
}

#[cfg(any(target_os = "macos", all(test, unix)))]
mod script {
    use std::path::Path;

    /// A word as `sh` reads it back, whatever is in it.
    fn quoted(word: &str) -> String {
        format!("'{}'", word.replace('\'', r"'\''"))
    }

    /// What the terminal runs. The user's own `docker` comes before the one
    /// hideCore links in its folder.
    pub fn text(container: &str, data_dir: &Path) -> String {
        let command = super::command(container).map(quoted).join(" ");
        let bin = quoted(&data_dir.join("bin").display().to_string());
        let title = quoted(container);
        format!(
            "#!/bin/sh\n\
             # Made by hideCore to open a shell in a container. It removes itself.\n\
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

    const HIDETERM: &str = "hideTerm";

    /// What an application that runs such files says it opens.
    const COMMAND_FILE: &[u8] = b"com.apple.terminal.shell-script";

    pub fn open(container: &str, data_dir: &Path, terminal: Option<&str>) -> io::Result<()> {
        let folder = data_dir.join("shells");
        fs::create_dir_all(&folder)?;
        // The terminal may show the name.
        let file = folder.join(format!("{container}.command"));
        let _ = fs::remove_file(&file);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&file)?
            .write_all(super::script::text(container, data_dir).as_bytes())?;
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
    use std::ffi::OsString;
    use std::io;
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// How a system starts the terminal its user chose.
    const SYSTEM_CHOICE: [&str; 3] = ["xdg-terminal-exec", "x-terminal-emulator", "cmd"];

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

    /// The console the user set as the default one opens it.
    #[cfg(windows)]
    const TERMINALS: [(&str, &[&str]); 1] = [("cmd", &["/C", "start", "hideCore"])];

    pub fn terminals() -> Vec<String> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let folders: Vec<_> = std::env::split_paths(&path).collect();
        TERMINALS
            .iter()
            // What stands for the system's choice is not one of its own.
            .filter(|(name, _)| !SYSTEM_CHOICE.contains(name))
            .filter(|(name, _)| folders.iter().any(|folder| folder.join(name).is_file()))
            .map(|(name, _)| (*name).to_owned())
            .collect()
    }

    pub fn open(container: &str, data_dir: &Path, terminal: Option<&str>) -> io::Result<()> {
        // The user's own `docker` comes before the one in hideCore's folder.
        let mut path = std::env::var_os("PATH").unwrap_or_default();
        let bin = data_dir.join("bin");
        if let Ok(longer) = std::env::join_paths(std::env::split_paths(&path).chain([bin])) {
            path = longer;
        }
        let Some(terminal) = terminal else {
            return start(&TERMINALS, container, &path);
        };
        // One nobody here knows is asked as most are.
        let known = TERMINALS.iter().find(|(name, _)| *name == terminal);
        let chosen = known.map_or((terminal, &["-e"][..]), |(name, before)| (name, *before));
        start(&[chosen], container, &path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other(format!("{terminal} was not found")),
            _ => error,
        })
    }

    /// Starts the first of `terminals` that there is on `path`.
    pub fn start(
        terminals: &[(&str, &[&str])],
        container: &str,
        path: &OsString,
    ) -> io::Result<()> {
        for (terminal, before) in terminals {
            let started = Command::new(terminal)
                .args(*before)
                .args(super::command(container))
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
        let script = folder.join("it's.command");
        std::fs::write(&script, script::text("shop-web-1", &folder.join("data's"))).unwrap();
        let output = Command::new("/bin/sh")
            .arg(&script)
            .env("PATH", folder.join("tools"))
            .output()
            .unwrap();
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(output.stdout, b"\x1b]0;shop-web-1\x07");
        let asked = std::fs::read_to_string(asked).unwrap();
        let words: Vec<_> = asked.lines().collect();
        assert_eq!(words, command("shop-web-1")[1..]);
        assert_eq!(words[..2], ["--context", "hidecore"]);
        assert!(!script.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_first_terminal_there_is() {
        let (folder, asked) = fake_docker("terminal");
        let path = [folder.join("tools"), folder.join("data's").join("bin")];
        let path = std::env::join_paths(path).unwrap();
        let env: (&str, &[&str]) = ("env", &["-u", "HOME"]);
        system::start(&[("no-such-terminal", &["-e"]), env], "db", &path).unwrap();
        let begun = std::time::Instant::now();
        while !asked.exists() {
            assert!(begun.elapsed().as_secs() < 5, "docker was never asked");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let words = std::fs::read_to_string(&asked).unwrap();
        assert_eq!(words.lines().nth(5), Some("db"));
        let none = system::start(&[("no-such-terminal", &[])], "db", &path);
        assert_eq!(none.unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
