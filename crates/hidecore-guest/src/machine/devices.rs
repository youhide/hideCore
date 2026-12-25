//! The serial ports that a machine gets (ADR 0046, 4): those chosen for it, as they come and go
//! while it runs.
//!
//! Each machine has a folder of the VM's for them. What is mounted there is seen in the machine
//! too, since the machine's own mount of the folder follows it. The machine cannot change it: it
//! gets the folder read-only, and nothing that it mounts comes back.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rustix::mount::{MountPropagationFlags, UnmountFlags, mount_bind, mount_change, unmount};

/// Where the folders are, on the VM's `/run`.
const FOLDERS: &str = "/run/devices";

static ALL: Mutex<All> = Mutex::new(All::new());

/// The machine's folder, once [`choose`] has made it.
pub fn folder(machine: &str) -> PathBuf {
    Path::new(FOLDERS).join(machine)
}

/// Gives a machine the ports with these names, now and whenever they are there. The others that
/// it had are gone from it at once.
pub fn choose(machine: &str, names: &[String]) -> io::Result<()> {
    let mut all = ALL.lock().expect("never poisoned");
    all.choose(machine, &folder(machine), names)
}

/// Forgets a machine that is gone.
pub fn forget(machine: &str) {
    let mut all = ALL.lock().expect("never poisoned");
    if let Err(error) = all.forget(machine) {
        log!("machine {machine}: its devices: {error}");
    }
}

/// A port that Linux has, until this is dropped.
pub struct There {
    name: String,
    file: PathBuf,
}

impl There {
    pub fn new(name: &str, file: PathBuf) -> Self {
        let mut all = ALL.lock().expect("never poisoned");
        // Of two with one name, the last has it.
        all.there.insert(name.to_owned(), file.clone());
        all.arrange();
        let name = name.to_owned();
        Self { name, file }
    }
}

impl Drop for There {
    fn drop(&mut self) {
        let mut all = ALL.lock().expect("never poisoned");
        if all.there.get(&self.name) == Some(&self.file) {
            all.there.remove(&self.name);
            all.arrange();
        }
    }
}

struct All {
    /// The files of the ports that Linux has, by their names.
    there: BTreeMap<String, PathBuf>,
    machines: BTreeMap<String, Place>,
}

struct Place {
    folder: PathBuf,
    chosen: Vec<String>,
    has: BTreeMap<String, PathBuf>,
}

impl All {
    const fn new() -> Self {
        Self {
            there: BTreeMap::new(),
            machines: BTreeMap::new(),
        }
    }

    fn choose(&mut self, machine: &str, folder: &Path, names: &[String]) -> io::Result<()> {
        if !self.machines.contains_key(machine) {
            fs::create_dir_all(folder)?;
            mount_bind(folder, folder)?;
            // What is mounted in it later is seen wherever it is mounted.
            mount_change(folder, MountPropagationFlags::SHARED)?;
            let place = Place {
                folder: folder.to_owned(),
                chosen: Vec::new(),
                has: BTreeMap::new(),
            };
            self.machines.insert(machine.to_owned(), place);
        }
        let place = self.machines.get_mut(machine).expect("it was made");
        place.chosen = names.to_vec();
        self.arrange();
        Ok(())
    }

    fn forget(&mut self, machine: &str) -> io::Result<()> {
        let Some(mut place) = self.machines.remove(machine) else {
            return Ok(());
        };
        place.chosen.clear();
        place.arrange(&self.there)?;
        unmount(&place.folder, UnmountFlags::DETACH)?;
        fs::remove_dir(&place.folder)
    }

    /// Has every machine have what it is to have.
    fn arrange(&mut self) {
        for (machine, place) in &mut self.machines {
            if let Err(error) = place.arrange(&self.there) {
                log!("machine {machine}: its devices: {error}");
            }
        }
    }
}

impl Place {
    fn arrange(&mut self, there: &BTreeMap<String, PathBuf>) -> io::Result<()> {
        let mut result = Ok(());
        let is_right = |name: &String, file: &PathBuf| {
            self.chosen.contains(name) && there.get(name) == Some(file)
        };
        let over: Vec<_> = self
            .has
            .extract_if(.., |name, file| !is_right(name, file))
            .collect();
        for (name, _) in over {
            let place = self.folder.join(name);
            // A program may have it open.
            let gone = unmount(&place, UnmountFlags::DETACH).map_err(io::Error::from);
            result = result.and(gone.and_then(|()| fs::remove_file(place)));
        }
        for name in &self.chosen {
            // Only the names of what is there are used for files: they were looked at.
            let Some((name, file)) = there.get_key_value(name) else {
                continue;
            };
            if self.has.contains_key(name) {
                continue;
            }
            let place = self.folder.join(name);
            let given = fs::write(&place, "")
                .and_then(|()| mount_bind(file, &place).map_err(io::Error::from));
            match given {
                Ok(()) => drop(self.has.insert(name.clone(), file.clone())),
                Err(error) => {
                    // Without the port it is an ordinary file, if it is there.
                    let _ = fs::remove_file(place);
                    result = result.and(Err(error));
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};

    use rustix::mount::MountFlags;
    use rustix::thread::UnshareFlags;

    use super::super::gifts::Table;
    use super::*;
    use crate::init::mount_fs;
    use crate::sys;

    /// Runs in a process of its own, with mounts of its own: this very test again.
    const ALONE: &str = "HIDECORE_TEST_DEVICES";
    const MACHINE: &str = "HIDECORE_TEST_DEVICES_MACHINE";

    #[test]
    fn a_running_machine_sees_what_comes_and_goes() {
        if let Some(folder) = std::env::var_os(ALONE) {
            alone(Path::new(&folder));
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("machine::devices::tests::a_running_machine_sees_what_comes_and_goes")
            .env(ALONE, folder.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        if said.contains("no namespaces here") {
            eprintln!("skipped: this system lets nobody make namespaces");
            return;
        }
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("all held"), "{said}\n{errors}");
    }

    /// Nothing by itself: the other test starts it.
    #[test]
    fn the_machine() {
        let Some(folder) = std::env::var_os(MACHINE).map(PathBuf::from) else {
            return;
        };
        sys::unshare(UnshareFlags::NEWNS).unwrap();
        let follows = MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC;
        mount_change("/", follows).unwrap();
        let mut table = Table::new(folder.join("given")).unwrap();
        table
            .add_what_changes(&folder.join("place"), "/there")
            .unwrap();
        let script = "mkdir there; mount --rbind \"$1\" there; mount --make-rshared /; \
                      cd there; echo it begins; exec sh";
        let status = Command::new("unshare")
            .args([
                "--user",
                "--map-root-user",
                "--mount",
                "--propagation",
                "unchanged",
            ])
            .args(["sh", "-c", script, "machine"])
            .arg(&table.gifts[0].place)
            .current_dir(&folder)
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn alone(folder: &Path) {
        let is_root = rustix::process::getuid().is_root();
        if !is_root || sys::unshare(UnshareFlags::NEWNS).is_err() {
            return println!("no namespaces here");
        }
        let private = MountPropagationFlags::PRIVATE | MountPropagationFlags::REC;
        mount_change("/", private).unwrap();
        // Devices, which the folder of a test may not allow.
        let folder = folder.canonicalize().unwrap();
        mount_fs(
            "tmpfs",
            folder.to_str().unwrap(),
            "tmpfs",
            MountFlags::empty(),
            "",
        )
        .unwrap();
        for name in ["one", "two"] {
            fs::write(folder.join(name), "").unwrap();
        }
        mount_bind("/dev/zero", folder.join("one")).unwrap();
        mount_bind("/dev/null", folder.join("two")).unwrap();

        let mut all = All::new();
        let place = folder.join("place");
        let port = |name: &str| name.to_owned();
        all.there.insert(port("before"), folder.join("one"));
        all.choose("work", &place, &[port("before"), port("later")])
            .unwrap();
        all.choose("other", &folder.join("other"), &[]).unwrap();

        // As outside and inside do it, each in a process and with mounts of its own.
        let mut machine = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--nocapture",
                "machine::devices::tests::the_machine",
            ])
            .env(MACHINE, &folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut to = machine.stdin.take().unwrap();
        let mut from = BufReader::new(machine.stdout.take().unwrap());
        let begun = |line: &String| line.trim() == "it begins";
        assert!(
            from.by_ref()
                .lines()
                .map_while(Result::ok)
                .any(|line| begun(&line))
        );
        let mut says = |command: &str| {
            writeln!(to, "{{ {command}; }} 2>&1 | tr '\\n' ' '; echo").unwrap();
            let mut line = String::new();
            from.read_line(&mut line).unwrap();
            line.trim().to_owned()
        };
        assert_eq!(says("ls"), "before");
        assert_eq!(says("head -c 2 before | od -An -tx1"), "00 00");

        all.there.insert(port("later"), folder.join("two"));
        all.there.insert(port("of nobody"), folder.join("two"));
        all.arrange();
        assert_eq!(says("ls"), "before later");
        assert_eq!(says("echo x > later && wc -c < later"), "0");
        assert_eq!(fs::read_dir(folder.join("other")).unwrap().count(), 0);

        // Pulled out while a program has it open, and in again at another place.
        assert_eq!(says("exec 3< before; echo open"), "open");
        all.there.remove("before");
        all.arrange();
        assert_eq!(says("ls"), "later");
        all.there.insert(port("before"), folder.join("two"));
        all.arrange();
        assert_eq!(says("wc -c < before"), "0");

        // Its root may take one away from itself, and nothing is under it.
        assert_eq!(says("umount later && wc -c < later"), "0");
        assert!(says("echo x > later").contains("Read-only"));
        // Its root neither adds to it nor changes what others have.
        assert!(says("touch mine").contains("Read-only"));
        assert!(says("mount -t tmpfs none . && echo mounted").contains("mounted"));
        assert!(place.join("later").exists());

        // Taken back, and gone with the machine.
        all.choose("work", &place, &[]).unwrap();
        assert_eq!(fs::read_dir(&place).unwrap().count(), 0);
        all.forget("work").unwrap();
        assert!(!place.exists());
        drop(to);
        machine.wait().unwrap();
        println!("all held");
    }
}
