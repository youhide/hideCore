//! `kubectl` for who has none, fetched as Kubernetes is turned on (ADR 0038): from its
//! publisher, and only what hideCore knows the checksum of.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use hidecore_client::terminal::{self, Found};
use hidecore_core::kubernetes::KUBECTL;

use crate::package::{checksum, download, flush};
use crate::release::Package;

const PLACE: &str = "https://dl.k8s.io/release";

/// Sees to it that the user's terminals find a `kubectl`: theirs, or else one of hideCore's,
/// which goes with the cluster. `tell` hears the bytes that came, of how many.
pub fn offer(data_dir: &Path, home: &Path, tell: &mut dyn FnMut(u64, u64)) -> io::Result<Found> {
    if terminal::have(data_dir, home, "kubectl") {
        return Ok(Found::Already);
    }
    let ours = KUBECTL.iter().find(|(system, processor, ..)| {
        (*system, *processor) == (std::env::consts::OS, std::env::consts::ARCH)
    });
    let Some((_, _, place, size, sha256)) = ours else {
        return Ok(Found::No);
    };
    let package = Package {
        url: format!("{PLACE}/{place}"),
        size: *size,
        sha256: (*sha256).to_owned(),
    };
    fetch(&package, data_dir, tell)?;
    terminal::offer_kubectl(data_dir, home)
}

fn fetch(package: &Package, data_dir: &Path, tell: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
    let file = terminal::kubectl(data_dir);
    if file.exists() && checksum(&file)? == package.sha256 {
        return Ok(());
    }
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = file.with_extension("new");
    let total = package.size;
    let fetched = download(
        package,
        &package.url,
        &new,
        &AtomicBool::new(false),
        &mut |done| tell(done, total),
    )
    .and_then(|()| {
        #[cfg(unix)]
        fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        flush(&new)?;
        // An old one may run.
        #[cfg(windows)]
        fs::rename(&file, file.with_extension("old")).or_else(|error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })?;
        fs::rename(&new, &file)?;
        // One that runs stays until the cluster goes.
        let _ = fs::remove_file(file.with_extension("old"));
        Ok(())
    });
    if fetched.is_err() {
        let _ = fs::remove_file(&new);
    }
    fetched
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::testing::Server;

    #[test]
    fn only_the_one_that_is_known_is_kept() {
        let server = Server::start();
        let folder = tempfile::tempdir().unwrap();
        let file = terminal::kubectl(folder.path());
        let program = b"a program".to_vec();
        let hash = Sha256::digest(&program);
        let package = Package {
            url: format!("{}/kubectl", server.address),
            size: program.len() as u64,
            sha256: hash.iter().map(|byte| format!("{byte:02x}")).collect(),
        };
        server.serve("/kubectl", 200, b"a progran".to_vec());
        let why = fetch(&package, folder.path(), &mut |_, _| {}).unwrap_err();
        assert!(why.to_string().contains("checksum"), "{why}");
        assert_eq!(fs::read_dir(folder.path().join("bin")).unwrap().count(), 0);

        server.serve("/kubectl", 200, program.clone());
        let mut told = Vec::new();
        fetch(&package, folder.path(), &mut |done, of| {
            told.push((done, of));
        })
        .unwrap();
        assert_eq!(told, [(9, 9)]);
        assert_eq!(fs::read(&file).unwrap(), program);
        // It is here now, and another one is not.
        server.serve("/kubectl", 404, Vec::new());
        fetch(&package, folder.path(), &mut |_, _| {}).unwrap();
        fs::write(&file, "an old one").unwrap();
        fetch(&package, folder.path(), &mut |_, _| {}).unwrap_err();
        assert_eq!(fs::read(&file).unwrap(), b"an old one");
    }
}
