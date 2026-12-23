//! What the daemon tells the launcher of a box: on Linux the user's own
//! namespaces take the VM's place (ADR 0028).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// A box, as `hidecore-guest box` is asked for one: this, as JSON, is its only
/// argument.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    /// The guest's base system, unpacked. It belongs to the user.
    pub base: PathBuf,
    /// What is kept: what the VM has on its data disk.
    pub data: PathBuf,
    /// Only the box's: where its root is put together and its sockets are.
    pub run: PathBuf,
    /// An empty cgroup that the box may do with as it likes.
    pub cgroup: PathBuf,
    /// The program that carries its network.
    pub pasta: PathBuf,
    /// The most memory it may hold, in bytes. `None`: what the computer has.
    pub memory: Option<u64>,
    /// How many processors' time it may take. `None`: all of them.
    pub cpus: Option<u32>,
    /// The ports that Docker chooses from by itself. It looks whether one is taken
    /// only in the box, so they are not among those the computer gives its own
    /// connections. `None`: the kernel's.
    pub ports: Option<(u16, u16)>,
    /// What the VM reads on its kernel's command line
    /// ([`crate::guest::BootConfig`]).
    pub boot: String,
}

/// The folder of [`Spec::run`] with the agent's sockets, one for each port it
/// has in the VM.
pub const DOOR: &str = "door";

/// The socket for `port` in the folder `door`.
pub fn socket(door: &Path, port: u32) -> PathBuf {
    door.join(format!("{port}.sock"))
}

/// What the box's cgroup is called, in the one of the daemon's service.
pub const CGROUP: &str = "box";

/// Whether no process is left in the cgroup at `dir` and those below it.
pub fn is_empty(dir: &Path) -> io::Result<bool> {
    let events = fs::read_to_string(dir.join("cgroup.events"))?;
    Ok(events.lines().any(|line| line == "populated 0"))
}

/// Removes what a box that has ended left at `cgroup`, and nothing in which a process is.
/// A machine's own system makes cgroups that belong to its users. Only for those `launcher`
/// takes the box's IDs, by what the data folder says.
pub fn clear(launcher: &Path, data_dir: &Path, cgroup: &Path) -> io::Result<()> {
    match remove_cgroups(cgroup) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
        result => return result,
    }
    let output = Command::new(launcher)
        .arg("box-clear")
        .args([data_dir, cgroup])
        .stdin(Stdio::null())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let why = said.lines().find_map(|line| line.split_once(": box: "));
    Err(io::Error::other(format!(
        "clearing the cgroups of the last run: {}",
        why.map_or(said.trim(), |(_, why)| why)
    )))
}

/// Removes the cgroup of a box and those below it, if it is one and nobody is in there.
/// Folders alone: the kernel's files go with them.
pub fn remove_cgroups(cgroup: &Path) -> io::Result<()> {
    if cgroup.file_name() != Some(CGROUP.as_ref()) || cgroup.is_symlink() {
        return Err(io::Error::other(format!(
            "{} is no box's",
            cgroup.display()
        )));
    }
    match is_empty(cgroup) {
        Ok(true) => remove(cgroup),
        Ok(false) => Err(io::Error::other("something runs in the box still")),
        // Somebody else was faster.
        Err(error) if error.kind() == io::ErrorKind::NotFound && !cgroup.exists() => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove(dir: &Path) -> io::Result<()> {
    let gone = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => return gone(error),
    };
    for entry in entries {
        let entry = entry?;
        // Of a link this says that it is one.
        if entry.file_type()?.is_dir() {
            remove(&entry.path())?;
        }
    }
    fs::remove_dir(dir).or_else(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cgroup_with_nobody_in_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_empty(dir.path()).is_err());
        for (events, empty) in [
            ("populated 0\nfrozen 0\n", true),
            ("populated 1\nfrozen 0\n", false),
        ] {
            fs::write(dir.path().join("cgroup.events"), events).unwrap();
            assert_eq!(is_empty(dir.path()).unwrap(), empty);
        }
    }

    #[test]
    fn only_a_box_goes_and_only_when_nobody_is_there() {
        let service = tempfile::tempdir().unwrap();
        let cgroup = service.path().join(CGROUP);
        let machine = cgroup.join("machines/one/user.slice");
        let events = cgroup.join("cgroup.events");
        let others = service.path().join("others");
        fs::create_dir_all(&machine).unwrap();
        fs::create_dir_all(others.join("deep")).unwrap();

        fs::write(&events, "populated 1\n").unwrap();
        let why = remove_cgroups(&cgroup).unwrap_err().to_string();
        assert!(why.contains("runs") && machine.exists(), "{why}");

        fs::write(&events, "populated 0\n").unwrap();
        for other in [service.path(), &others, &cgroup.join("machines")] {
            let why = remove_cgroups(other).unwrap_err().to_string();
            assert!(why.ends_with("is no box's"), "{why}");
        }
        assert!(machine.exists());

        // The kernel's files go with their folder. Here they stay, and it for them.
        #[cfg(unix)]
        std::os::unix::fs::symlink(&others, cgroup.join("link")).unwrap();
        assert!(remove_cgroups(&cgroup).is_err());
        assert!(events.exists() && !cgroup.join("machines").exists());
        assert!(others.join("deep").exists(), "behind a link");

        fs::remove_dir_all(&cgroup).unwrap();
        remove_cgroups(&cgroup).unwrap();
    }
}
