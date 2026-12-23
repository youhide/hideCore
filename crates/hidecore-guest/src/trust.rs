//! The certificates that the engine trusts beyond the system's own (ADR 0032). The host
//! gives them to the agent, and the docker environment takes them before `dockerd`
//! starts, which reads its list only once. The image on the disk stays as it is.

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, Instant};

use hidecore_core::guest::RegistryFile;

use crate::init::TRUST;

/// The list of the system, which `dockerd` and `git` read.
const LIST: &str = "/etc/ssl/certs/ca-certificates.crt";

/// How long Docker waits for the host. One that says nothing is no reason for never
/// starting.
const PATIENCE: Duration = Duration::from_secs(10);

/// Where Docker looks for what a single registry needs, and where the agent keeps it.
const REGISTRIES: &str = "/etc/docker/certs.d";
const GIVEN: &str = "certs.d";

const LONGEST: usize = 8 << 20;

/// Keeps what the host gave, for the environment to find.
pub fn give(certificates: &[String], registries: &[RegistryFile]) -> io::Result<()> {
    give_in(Path::new(TRUST), certificates, registries)
}

fn give_in(folder: &Path, certificates: &[String], registries: &[RegistryFile]) -> io::Result<()> {
    let text = joined(certificates)?;
    if !registries.iter().all(RegistryFile::is_sound) {
        return Err(io::Error::other("a registry's file that is none"));
    }
    for file in registries {
        let folder = folder.join(GIVEN).join(&file.registry);
        fs::create_dir_all(&folder)?;
        let path = folder.join(&file.name);
        fs::write(&path, "")?;
        // It may be a key.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        fs::write(path, &file.text)?;
    }
    // Whole or not at all, and last: somebody waits for it.
    let new = folder.join("new");
    fs::write(&new, text)?;
    fs::rename(new, folder.join("given.pem"))
}

fn joined(certificates: &[String]) -> io::Result<String> {
    let whole = |text: &String| {
        text.starts_with("-----BEGIN CERTIFICATE-----\n")
            && text.ends_with("\n-----END CERTIFICATE-----\n")
    };
    if !certificates.iter().all(whole) {
        return Err(io::Error::other("something else than certificates"));
    }
    let text = certificates.concat();
    if text.len() > LONGEST {
        return Err(io::Error::other("too many certificates"));
    }
    Ok(text)
}

/// Waits for what the host gives, and adds it to the environment's list.
pub fn take() -> io::Result<()> {
    let given = wait(&Path::new(TRUST).join("given.pem"), PATIENCE)?;
    let registries = Path::new(TRUST).join(GIVEN);
    if registries.is_dir() {
        fs::create_dir_all(Path::new(REGISTRIES).parent().expect("in /etc"))?;
        symlink(registries, REGISTRIES)?;
    }
    if given.is_empty() {
        return Ok(());
    }
    // The image's, as every start of the environment has a layer of its own over it.
    let own = fs::read_to_string(LIST)?;
    fs::write(LIST, format!("{own}\n{given}"))
}

fn wait(file: &Path, patience: Duration) -> io::Result<String> {
    let deadline = Instant::now() + patience;
    loop {
        match fs::read_to_string(file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::other("they did not come"));
            }
            given => return given,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";

    #[test]
    fn only_certificates() {
        assert_eq!(joined(&[]).unwrap(), "");
        assert_eq!(joined(&[ONE.into(), ONE.into()]).unwrap(), ONE.repeat(2));
        for wrong in ["", "x", &ONE[1..], ONE.trim_end()] {
            assert!(joined(&[ONE.into(), wrong.into()]).is_err(), "{wrong:?}");
        }
        assert!(joined(&vec![ONE.into(); LONGEST / ONE.len() + 1]).is_err());
    }

    #[test]
    fn registries_files_go_into_their_folders() {
        let folder = tempfile::tempdir().unwrap();
        let file = |registry: &str| RegistryFile {
            registry: registry.into(),
            name: "client.key".into(),
            text: "k".into(),
        };
        give_in(folder.path(), &[ONE.into()], &[file("shop.test:5000")]).unwrap();
        let key = folder.path().join("certs.d/shop.test:5000/client.key");
        assert_eq!(fs::read_to_string(&key).unwrap(), "k");
        let mode = fs::metadata(key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(give_in(folder.path(), &[], &[file("..")]).is_err());
        // What came before is still there.
        assert_eq!(
            fs::read_to_string(folder.path().join("given.pem")).unwrap(),
            ONE
        );
    }

    #[test]
    fn waits_for_the_host_and_not_for_ever() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("given.pem");
        assert!(wait(&file, Duration::from_millis(10)).is_err());
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(&file, Duration::from_secs(20)));
            fs::write(folder.path().join("new"), ONE).unwrap();
            fs::rename(folder.path().join("new"), &file).unwrap();
            assert_eq!(waiting.join().unwrap().unwrap(), ONE);
        });
    }
}
