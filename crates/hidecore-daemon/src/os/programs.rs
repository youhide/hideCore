//! What a machine asks to run on Windows.

use std::env::{home_dir, split_paths};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use hidecore_core::machine::Terminal;
use hidecore_platform::ipc::BlockingStream;
use hidecore_platform::windows::{environment, is_raised};
use hidecore_session::own;

use super::super::Folder;
use super::path_here;

/// What a program's name may leave out, in the order in which it is looked for. The others in
/// `PATHEXT` are scripts, which are no programs to the system.
const ENDINGS: [&str; 4] = ["com", "exe", "bat", "cmd"];

/// A command that runs.
pub struct Running {
    program: hidecore_session::Program,
    leader: own::Leader,
}

impl Running {
    /// Carries it to its end over `client`, and ends it if that one leaves. Blocking.
    pub fn carry(self, client: BlockingStream) -> io::Result<()> {
        let Self { program, leader } = self;
        program.carry(client, |times| leader.end(times))
    }
}

/// Starts a command as this process's user, never with an administrator's rights that the
/// user's own programs do not have. PowerShell without one.
pub fn run(
    ours: Command,
    command: Vec<String>,
    folder: &Folder,
    terminal: Option<&Terminal>,
) -> io::Result<Running> {
    start(is_raised()?, ours, command, folder, terminal)
}

/// As [`run`], from a process that `is_raised` or not.
fn start(
    is_raised: bool,
    ours: Command,
    command: Vec<String>,
    folder: &Folder,
    terminal: Option<&Terminal>,
) -> io::Result<Running> {
    if is_raised {
        return Err(io::Error::other(
            "hideCore runs as administrator, and no command does",
        ));
    }
    // As a new terminal has it. This process may be older than what was installed since.
    let environment = environment().unwrap_or_else(|error| {
        log!("the user's environment: {error}");
        std::env::vars_os().collect()
    });
    let is_path = |(name, _): &&(OsString, OsString)| name.eq_ignore_ascii_case("PATH");
    let path = environment.iter().find(is_path);
    let path = path.map_or_else(OsString::new, |(_, path)| path.clone());
    let folder = folder_here(folder);
    let mut words = command.into_iter();
    let program = match words.next() {
        Some(name) => find(&name, &path, &folder)?,
        None => find("pwsh", &path, &folder).or_else(|_| find("powershell", &path, &folder))?,
    };
    let args = words.collect();
    let (program, leader) = own::start(&ours, &program, args, environment, &folder, terminal)?;
    Ok(Running { program, leader })
}

/// The program that a name or a path is for. A name is never looked for in the folder that
/// the command is run from, where anybody may have put one: that takes `./name`.
fn find(name: &str, path: &OsStr, folder: &Path) -> io::Result<PathBuf> {
    let is_path = name.contains(['/', '\\', ':']);
    let places: Vec<PathBuf> = if is_path {
        vec![folder.join(path_here(name))]
    } else {
        split_paths(path).map(|place| place.join(name)).collect()
    };
    places
        .iter()
        .filter(|place| place.is_absolute())
        .find_map(|place| with_ending(place))
        .ok_or_else(|| {
            let message = format!("there is no program {name} on your computer");
            io::Error::new(io::ErrorKind::NotFound, message)
        })
}

fn with_ending(place: &Path) -> Option<PathBuf> {
    let has_one = place
        .extension()
        .is_some_and(|ending| ENDINGS.iter().any(|one| ending.eq_ignore_ascii_case(one)));
    let whole = has_one.then(|| place.to_owned());
    let longer = ENDINGS.iter().map(|ending| {
        let mut longer = place.as_os_str().to_owned();
        longer.push(".");
        longer.push(ending);
        longer.into()
    });
    whole
        .into_iter()
        .chain(longer)
        .find(|place| place.is_file())
}

/// The folder here for a command from a folder there: the same, if the machine has it from
/// here. The user's own otherwise.
fn folder_here(folder: &Folder) -> PathBuf {
    let real = |path: &str| Path::new(&path_here(path)).canonicalize().ok();
    let same = || {
        let there = folder.there?;
        // `..` means something else to Windows, which does not look at links for it.
        let is_plain = |part| matches!(part, Component::RootDir | Component::Normal(_));
        if !Path::new(there).components().all(is_plain) {
            return None;
        }
        let here = PathBuf::from(path_here(there));
        if !here.is_absolute() {
            return None;
        }
        let is_at = here.canonicalize().ok().filter(|path| path.is_dir())?;
        let mut shares = folder.shares.iter().filter_map(|share| real(&share.path));
        let mut hidden = folder.hidden.iter().filter_map(|path| real(path));
        let is_shared = shares.any(|share| is_at.starts_with(share));
        (is_shared && !hidden.any(|hidden| is_at.starts_with(hidden))).then_some(here)
    };
    same().or_else(home_dir).unwrap_or_else(|| r"C:\".into())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use hidecore_core::drives;
    use hidecore_core::machine::Share;

    use super::*;

    #[test]
    fn the_same_folder_only_where_it_is_the_same() {
        let folder = tempfile::tempdir().unwrap();
        for path in [r"home\.hidecore\x", r"home\Git Hub", "homes"] {
            fs::create_dir_all(folder.path().join(path)).unwrap();
        }
        let path = folder.path().to_str().unwrap();
        let there = drives::into_box(path).unwrap();
        let shares = [Share {
            path: format!("{there}/home"),
            read_only: false,
        }];
        let hidden = [format!("{there}/home/.hidecore")];
        let here = |there: Option<&str>| {
            folder_here(&Folder {
                there,
                shares: &shares,
                hidden: &hidden,
            })
        };
        let git = here(Some(&format!("{there}/home/Git Hub")));
        assert_eq!(
            git.canonicalize().unwrap(),
            folder.path().join(r"home\Git Hub").canonicalize().unwrap()
        );
        assert!(!git.to_str().unwrap().starts_with(r"\\"), "{git:?}");
        let home = home_dir().unwrap();
        for other in [
            "/etc",
            "Git Hub",
            "/mnt/c",
            r"\\localhost\c$",
            &format!("{there}/home/none"),
            &format!("{there}/home/Git Hub/../../homes"),
            &format!("{there}/homes"),
            &format!("{there}/home/.hidecore/x"),
            &format!("{there}/home/.HIDECORE/x"),
        ] {
            assert_eq!(here(Some(other)), home, "{other}");
        }
        assert_eq!(here(None), home);
    }

    #[test]
    fn an_administrator_runs_none() {
        let start = |is_raised| {
            let folder = Folder {
                there: None,
                shares: &[],
                hidden: &[],
            };
            // It gets as far as looking for this one, and nothing is started either way.
            let command = vec!["hidecore-no-such-program".to_owned()];
            start(is_raised, Command::new("none"), command, &folder, None).err()
        };
        let refused = start(true).expect("refused");
        assert!(refused.to_string().contains("administrator"), "{refused}");
        let missing = start(false).expect("there is none");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
    }

    #[test]
    fn programs_by_name_and_by_path() {
        let folder = tempfile::tempdir().unwrap();
        let [bin, other, at] = ["bin", "other", "at"].map(|name| folder.path().join(name));
        for (place, name) in [
            (&bin, "npm"),
            (&bin, "npm.cmd"),
            (&bin, "two.exe"),
            (&other, "two.com"),
            (&bin, "node.js"),
            (&at, "here.exe"),
        ] {
            fs::create_dir_all(place).unwrap();
            fs::write(place.join(name), "").unwrap();
        }
        // One that is no whole path is nobody's.
        let path = std::env::join_paths([Path::new("."), &bin, &other]).unwrap();
        let find = |name: &str| find(name, &path, &at).ok();
        // Not the script for Git's shell that lies next to it.
        assert_eq!(find("npm"), Some(bin.join("npm.cmd")));
        assert_eq!(find("two"), Some(bin.join("two.exe")));
        assert_eq!(find("TWO.COM"), Some(other.join("TWO.COM")));
        assert_eq!(find("node.js"), None);
        assert_eq!(find("here"), None);
        assert_eq!(
            find("./here").unwrap().canonicalize().unwrap(),
            at.join("here.exe").canonicalize().unwrap()
        );
        let whole = bin.join("two").to_str().unwrap().to_owned();
        assert_eq!(find(&whole), Some(bin.join("two.exe")));
        let there = drives::into_box(&whole).unwrap();
        assert!(find(&there).is_some(), "{there}");
        assert_eq!(find(""), None);
    }

    /// `cmd` reads its line in a way of its own: words that it would take for more than
    /// words come out as they are, or it is not started.
    #[test]
    fn the_words_for_a_script_stay_words() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("say.cmd");
        fs::write(&script, "@echo off\r\necho %*\r\n").unwrap();
        let made = folder.path().join("made");
        let hostile = format!("\"&echo x>{}&\"", made.display());
        let output = Command::new(&script)
            .args(["a b", "%PATH%"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert_eq!(said.trim_end(), r#""a b" "%PATH%""#);
        let _ = Command::new(&script).args([&hostile, "x"]).output();
        assert!(!made.exists());
    }
}
