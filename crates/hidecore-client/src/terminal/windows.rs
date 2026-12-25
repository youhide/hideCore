//! What new terminals find on Windows: the programs in the folders of `PATH`, the computer's
//! and then the user's. hideCore's own folder is at the end of the user's from its first start
//! on (ADR 0030), so a `kubectl` in it needs nothing more.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use super::{Found, folder};
use crate::command_line::in_app;

/// Where the variables of all users are, and in the user's own key theirs.
const OF_ALL: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const OF_USER: &str = "Environment";
const PATH: &str = "Path";

/// How the name of a program ends that needs no ending to be found.
const ENDINGS: [&str; 4] = ["com", "exe", "bat", "cmd"];

/// `PATH` as it is written, with the names of other variables in it. Empty where there is none.
pub fn path_in(root: &Key, key: &str) -> io::Result<String> {
    const NOT_FOUND: u32 = 0x8007_0002;
    match root.open(key).and_then(|key| key.get_string(PATH)) {
        Err(error) if error.code().0.cast_unsigned() == NOT_FOUND => Ok(String::new()),
        value => Ok(value?),
    }
}

/// Whether a new terminal finds a command, whoever sees to that.
pub fn have(_: &Path, _: &Path, command: &str) -> bool {
    let written = [(LOCAL_MACHINE, OF_ALL), (CURRENT_USER, OF_USER)]
        .into_iter()
        .filter_map(|(root, key)| path_in(root, key).ok())
        .map(|path| expand(&path, |name| env::var(name).ok()));
    // Its own: a shell may have more by a file that it reads.
    let here = env::var("PATH").unwrap_or_default();
    written.chain([here]).any(|path| is_on(&path, command))
}

fn is_on(path: &str, command: &str) -> bool {
    env::split_paths(path).any(|folder| {
        // One that begins nowhere is of the folder that a terminal is in.
        let is_there = |ending: &&str| folder.join(format!("{command}.{ending}")).is_file();
        folder.is_absolute() && ENDINGS.iter().any(is_there)
    })
}

/// Puts the values of variables in the place of their names. What is none stays as it is.
fn expand(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let (mut all, mut rest) = (String::new(), text);
    while let Some((before, after)) = rest.split_once('%') {
        all += before;
        let named = after.split_once('%');
        match named.and_then(|(name, after)| Some((value(name)?, after))) {
            Some((value, after)) => {
                all += &value;
                rest = after;
            }
            None => {
                all.push('%');
                rest = after;
            }
        }
    }
    all + rest
}

/// The `kubectl` that hideCore fetches: beside `hidecore`, which terminals find. One that was
/// only built has no such place.
pub fn kubectl(data_dir: &Path) -> PathBuf {
    let app = env::current_exe()
        .ok()
        .filter(|program| in_app(program).is_some());
    let bin = app.and_then(|program| program.parent().map(Path::to_owned));
    bin.unwrap_or_else(|| folder(data_dir)).join("kubectl.exe")
}

/// Whether terminals find the one that is there now. The user may have taken the folder out.
pub fn offer_kubectl(data_dir: &Path, home: &Path) -> io::Result<Found> {
    Ok(match have(data_dir, home, "kubectl") {
        true => Found::Ours { new: true },
        false => Found::No,
    })
}

pub fn withdraw_kubectl(data_dir: &Path) -> io::Result<()> {
    super::take_away(&kubectl(data_dir))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn variables_have_their_values() {
        let value = |name: &str| (name == "HOME").then(|| r"C:\Users\ana".to_owned());
        for (text, wanted) in [
            (r"%HOME%\bin;C:\x", r"C:\Users\ana\bin;C:\x"),
            (r"C:\100%;%HOME%", r"C:\100%;C:\Users\ana"),
            (r"%OTHER%\bin;%HOME%", r"%OTHER%\bin;C:\Users\ana"),
            ("%", "%"),
            ("", ""),
        ] {
            assert_eq!(expand(text, value), wanted);
        }
    }

    #[test]
    fn a_command_is_found_by_its_name_alone() {
        let folder = tempfile::tempdir().unwrap();
        let path = format!(r"C:\nowhere;;{}", folder.path().display());
        assert!(!is_on(&path, "kubectl"));
        fs::write(folder.path().join("kubectl"), "").unwrap();
        assert!(!is_on(&path, "kubectl"), "not for Windows");
        fs::write(folder.path().join("kubectl.cmd"), "").unwrap();
        assert!(is_on(&path, "kubectl"));
        assert!(!is_on(&path, "kube"));
        assert!(have(Path::new(""), Path::new(""), "cmd"));
        assert!(!have(Path::new(""), Path::new(""), "no-such-command"));
    }

    #[test]
    fn one_that_runs_goes_too() {
        let data = tempfile::tempdir().unwrap();
        let file = kubectl(data.path());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let waits = Path::new(&env::var("SystemRoot").unwrap()).join(r"System32\ping.exe");
        fs::copy(waits, &file).unwrap();
        let mut runs = std::process::Command::new(&file)
            .args(["-n", "1000", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        withdraw_kubectl(data.path()).unwrap();
        assert!(!file.exists());
        runs.kill().unwrap();
        runs.wait().unwrap();
        withdraw_kubectl(data.path()).unwrap();
        assert_eq!(
            fs::read_dir(file.parent().unwrap()).unwrap().count(),
            0,
            "what was moved aside is gone too"
        );
    }
}
