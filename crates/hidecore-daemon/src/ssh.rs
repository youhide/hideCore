//! What the host's own `ssh` needs to reach the machines (ADR 0023, 6), in a
//! folder of ours: a key pair, the machines' host keys, and a configuration with
//! a host for each. The user's `~/.ssh/config` is not touched here: it includes
//! ours once the user wants it to.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hidecore_core::machine::{self, Machine};
use hidecore_platform::files::{make_private_folder, new_private_file, only_users};
use ssh_key::getrandom::SysRng;
use ssh_key::rand_core::UnwrapErr;
use ssh_key::{Algorithm, LineEnding, PrivateKey};

use crate::engine::{Backend, Engine};
use crate::machines::ForMachines;

const KEY: &str = "id_ed25519";
const KNOWN_HOSTS: &str = "known_hosts";
const CONFIG: &str = "config";

pub struct Ssh {
    folder: PathBuf,
    /// The `hidecore` that leads `ssh` to a machine.
    command: PathBuf,
    /// Held while the key pair is made.
    making: Mutex<()>,
}

impl Ssh {
    pub fn new(folder: PathBuf, command: PathBuf) -> Self {
        Self {
            folder,
            command,
            making: Mutex::default(),
        }
    }

    /// With the `hidecore` that came with this daemon.
    pub fn beside_this_program(folder: PathBuf) -> io::Result<Self> {
        let daemon = std::env::current_exe()?.canonicalize()?;
        Ok(Self::new(
            folder,
            daemon.with_file_name(format!("hidecore{}", std::env::consts::EXE_SUFFIX)),
        ))
    }

    /// The public key for the machines. The pair is made the first time.
    pub fn key(&self) -> io::Result<String> {
        let _alone = self.making.lock().expect("never poisoned");
        self.guard()?;
        let file = self.folder.join(KEY);
        let key = match fs::read(&file) {
            Ok(text) => PrivateKey::from_openssh(text).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let key = PrivateKey::random(&mut UnwrapErr(SysRng), Algorithm::Ed25519);
                let mut key = key.map_err(io::Error::other)?;
                key.set_comment("hideCore");
                let text = key.to_openssh(LineEnding::LF).map_err(io::Error::other)?;
                self.write(KEY, &text)?;
                key
            }
            Err(error) => return Err(error),
        };
        key.public_key().to_openssh().map_err(io::Error::other)
    }

    /// Sees to it that nobody but the user opens what is in the folder: `ssh` takes no key
    /// that others can read, and one of them may have been put here in another way.
    fn guard(&self) -> io::Result<()> {
        let files = [KEY, KNOWN_HOSTS, CONFIG].map(|name| self.folder.join(name));
        for path in std::iter::once(&self.folder).chain(&files) {
            match only_users(path) {
                Ok(true) => log!("{}: is the user's alone now", path.display()),
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// Writes a file of the folder, whole or not at all, for the user alone.
    fn write(&self, name: &str, text: &str) -> io::Result<()> {
        make_private_folder(&self.folder)?;
        only_users(&self.folder)?;
        let new = self.folder.join(format!("{name}.new"));
        match fs::remove_file(&new) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = new_private_file(&new)?;
        file.write_all(text.as_bytes())?;
        fs::rename(&new, self.folder.join(name))
    }

    fn config(&self, machines: &[Machine]) -> String {
        let mut text = String::from(
            "# hideCore writes this file: a change here is lost. `hidecore ssh setup` has\n\
             # ~/.ssh/config include it.\n",
        );
        let key = quoted(&self.folder.join(KEY));
        let known_hosts = quoted(&self.folder.join(KNOWN_HOSTS));
        let command = for_shell(&self.command);
        for machine in machines.iter().filter(|machine| is_safe(machine)) {
            let host = machine::ssh_host(&machine.name);
            let _ = write!(
                text,
                "\n\
                 Host {host}\n    \
                 HostName {host}\n    \
                 HostKeyAlias {host}\n    \
                 User {}\n    \
                 ProxyCommand {command} ssh-proxy {}\n    \
                 IdentityFile {key}\n    \
                 IdentitiesOnly yes\n    \
                 UserKnownHostsFile {known_hosts}\n    \
                 StrictHostKeyChecking yes\n",
                machine.ssh.user, machine.name
            );
        }
        text
    }

    fn known_hosts(machines: &[Machine]) -> String {
        let machines = machines.iter().filter(|machine| is_safe(machine));
        machines.fold(String::new(), |mut text, machine| {
            let host = machine::ssh_host(&machine.name);
            let _ = writeln!(text, "{host} {}", machine.ssh.host_key);
            text
        })
    }

    fn tell(&self, machines: &[Machine]) -> io::Result<()> {
        // `ssh` needs it for the first machine too.
        self.key()?;
        for (name, text) in [
            (KNOWN_HOSTS, Self::known_hosts(machines)),
            (CONFIG, self.config(machines)),
        ] {
            // The machines change often, and what is said of them here seldom.
            if fs::read_to_string(self.folder.join(name)).ok().as_ref() != Some(&text) {
                self.write(name, &text)?;
            }
        }
        Ok(())
    }
}

/// Whether what a machine says of itself can stand in a file that `ssh` reads.
/// Its root writes the user's name, and a word too much there would be an option
/// for a program on the host, or an error for every use of `ssh`.
fn is_safe(machine: &Machine) -> bool {
    let is_name = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let user = &machine.ssh.user;
    let key = machine.ssh.host_key.strip_prefix("ssh-ed25519 ");
    machine::check_name(&machine.name).is_ok()
        && !user.is_empty()
        && !user.starts_with('-')
        && user.chars().all(is_name)
        && key.is_some_and(|key| {
            let is_base64 = |c: char| c.is_ascii_alphanumeric() || "+/=".contains(c);
            !key.is_empty() && key.chars().all(is_base64)
        })
}

/// A path for `ssh`, to which `%` says that something is to be put there, and `\` that
/// what follows means something else. Windows takes `/` too.
fn quoted(path: &Path) -> String {
    let path = path.to_string_lossy();
    let path = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    };
    format!("\"{path}\"").replace('%', "%%")
}

/// A path in the command that `ssh` gives to the user's shell, or on Windows starts itself.
fn for_shell(path: &Path) -> String {
    if cfg!(windows) {
        return quoted(path);
    }
    let path = path.to_string_lossy().replace('\'', r"'\''");
    format!("'{path}'").replace('%', "%%")
}

/// Keeps the files in step with the machines, for as long as the daemon runs.
pub async fn keep<B: Backend>(engine: Arc<Engine<B>>, host: Arc<ForMachines>) {
    let Some(ssh) = &host.ssh else {
        return;
    };
    if let Err(error) = ssh.guard() {
        log!("{}: {error}", ssh.folder.display());
    }
    let mut machines = engine.machines();
    if machines.borrow_and_update().is_empty() {
        // Those of the last time may not be read yet, and without any there is
        // nothing to write.
        if machines.changed().await.is_err() {
            return;
        }
    }
    loop {
        let now = machines.borrow_and_update().clone();
        if let Err(error) = ssh.tell(&now) {
            log!("{}: {error}", ssh.folder.display());
        }
        if machines.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(name: &str, user: &str, host_key: &str) -> Machine {
        let machine = serde_json::json!({
            "name": name, "distro": "ubuntu", "release": "26.04", "running": false,
            "ssh": { "user": user, "host_key": host_key },
        });
        serde_json::from_value(machine).unwrap()
    }

    const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIB+x/w==";

    #[test]
    fn a_host_for_each_machine() {
        let ssh = Ssh::new(
            "/Users/a b/.hidecore/ssh".into(),
            "/It's 5%/hidecore".into(),
        );
        let machines = [
            machine("ubuntu", "ana", HOST_KEY),
            machine("dev", "ana.b", HOST_KEY),
        ];
        let text = ssh.config(&machines);
        let command = if cfg!(windows) {
            "\"/It's 5%%/hidecore\""
        } else {
            r"'/It'\''s 5%%/hidecore'"
        };
        let first = format!(
            "\nHost ubuntu.hidecore\n    \
                     HostName ubuntu.hidecore\n    \
                     HostKeyAlias ubuntu.hidecore\n    \
                     User ana\n    \
                     ProxyCommand {command} ssh-proxy ubuntu\n    \
                     IdentityFile \"/Users/a b/.hidecore/ssh/id_ed25519\"\n    \
                     IdentitiesOnly yes\n    \
                     UserKnownHostsFile \"/Users/a b/.hidecore/ssh/known_hosts\"\n    \
                     StrictHostKeyChecking yes\n"
        );
        assert!(text.contains(&first), "{text}");
        assert!(text.contains("\nHost dev.hidecore\n"), "{text}");
        let known = Ssh::known_hosts(&machines);
        assert!(known.starts_with(&format!("ubuntu.hidecore {HOST_KEY}\n")));
        assert_eq!(known.lines().count(), 2);
    }

    #[test]
    fn a_machine_adds_nothing_of_its_own() {
        let ssh = Ssh::new("/ssh".into(), "/hidecore".into());
        let bad = [
            machine("a", "ana ProxyCommand=x", HOST_KEY),
            machine("b", "ana\nProxyCommand x", HOST_KEY),
            machine("c", "-oProxyCommand", HOST_KEY),
            machine("d", "", HOST_KEY),
            machine("e", "%h", HOST_KEY),
            machine("f", "ana", ""),
            machine("g", "ana", &format!("{HOST_KEY}\nother.example {HOST_KEY}")),
            machine("h *", "ana", HOST_KEY),
        ];
        assert!(!ssh.config(&bad).contains("Host "));
        assert_eq!(Ssh::known_hosts(&bad), "");
    }

    #[test]
    fn a_key_is_made_once_for_the_user_alone() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("ssh");
        let ssh = Ssh::new(folder.clone(), "/hidecore".into());
        let key = ssh.key().unwrap();
        assert!(key.starts_with("ssh-ed25519 AAAA") && key.ends_with(" hideCore"));
        assert_eq!(ssh.key().unwrap(), key);
        ssh.tell(&[machine("ubuntu", "ana", HOST_KEY)]).unwrap();
        // The folder and all in it.
        for name in ["", KEY, KNOWN_HOSTS, CONFIG] {
            assert!(!only_users(&folder.join(name)).unwrap(), "{name}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&folder), 0o700);
            for name in [KEY, KNOWN_HOSTS, CONFIG] {
                assert_eq!(mode(&folder.join(name)), 0o600, "{name}");
            }
        }
    }
}
