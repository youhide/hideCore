//! What the daemon tells the launcher of a box: on Linux the user's own
//! namespaces take the VM's place (ADR 0028).

use std::fs;
#[cfg(target_os = "linux")]
use std::io;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use crate::cgroups;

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
    /// The folder with the sockets for windows ([`crate::desktop`]), of the computer's
    /// desktop. `None`: there are none.
    #[serde(default)]
    pub windows: Option<PathBuf>,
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
    /// Whether the box must not reach a computer around its VM (ADR 0033): nothing in it
    /// can then make a socket of vsock, by any way.
    #[serde(default)]
    pub sealed: bool,
}

/// The first of what a box that did not start complained of in `console`, which is the
/// nearest to the cause.
pub fn first_complaint(console: &Path) -> Option<String> {
    let console = fs::read_to_string(console).ok()?;
    let mut said = console
        .lines()
        .filter_map(|line| Some(line.split_once(": box: ")?.1.to_owned()));
    said.next()
}

/// Why a box did not start, from what it wrote to `console`.
pub fn why(console: &Path) -> String {
    first_complaint(console)
        .unwrap_or_else(|| "the box ended without saying why: see `hidecore logs --vm`".to_owned())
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

/// Removes what a box that has ended left at `cgroup`, and nothing in which a process is.
/// A machine's own system makes cgroups that belong to its users. Only for those `launcher`
/// takes the box's IDs, by what the data folder says.
#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
pub fn remove_cgroups(cgroup: &Path) -> io::Result<()> {
    if cgroup.file_name() != Some(CGROUP.as_ref()) || cgroup.is_symlink() {
        return Err(io::Error::other(format!(
            "{} is no box's",
            cgroup.display()
        )));
    }
    match cgroups::is_empty(cgroup) {
        Ok(true) => cgroups::remove(cgroup),
        Ok(false) => Err(io::Error::other("something runs in the box still")),
        // Somebody else was faster.
        Err(error) if error.kind() == io::ErrorKind::NotFound && !cgroup.exists() => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_start_says_the_first_cause() {
        let console = tempfile::NamedTempFile::new().unwrap();
        assert!(why(console.path()).contains("hidecore logs"));
        let said = "hidecore-guest [1.2 06:26:05.398Z]: box: no newuidmap on this computer\n\
                    hidecore-guest [1.3 06:26:05.399Z]: box: failed to fill whole buffer\n";
        fs::write(console.path(), said).unwrap();
        assert_eq!(why(console.path()), "no newuidmap on this computer");
    }

    #[cfg(target_os = "linux")]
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
        std::os::unix::fs::symlink(&others, cgroup.join("link")).unwrap();
        assert!(remove_cgroups(&cgroup).is_err());
        assert!(events.exists() && !cgroup.join("machines").exists());
        assert!(others.join("deep").exists(), "behind a link");

        fs::remove_dir_all(&cgroup).unwrap();
        remove_cgroups(&cgroup).unwrap();
    }
}
