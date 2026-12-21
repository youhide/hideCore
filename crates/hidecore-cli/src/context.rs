//! The `hidecore` Docker context (ADR 0007), written straight into Docker's
//! context store so it exists even on a Mac without the `docker` command.
//! The current context is left alone: switching is the user's choice.
//!
//! The store keeps each context in `contexts/meta/<sha256 of its name>/
//! meta.json`, under `$DOCKER_CONFIG` or `~/.docker`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};

pub const NAME: &str = "hidecore";

/// Docker's configuration folder.
pub fn docker_config(home: &Path) -> PathBuf {
    std::env::var_os("DOCKER_CONFIG")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".docker"), PathBuf::from)
}

fn meta_dir(docker_config: &Path, name: &str) -> PathBuf {
    let digest = Sha256::digest(name.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    docker_config.join("contexts").join("meta").join(hex)
}

/// Creates the context, or points it at `socket` again. Returns whether
/// anything changed.
pub fn install(docker_config: &Path, socket: &Path) -> io::Result<bool> {
    let meta = json!({
        "Name": NAME,
        "Metadata": { "Description": "hideCore" },
        "Endpoints": {
            "docker": {
                "Host": format!("unix://{}", socket.display()),
                "SkipTLSVerify": false,
            }
        }
    });
    let text = serde_json::to_string(&meta).map_err(io::Error::other)?;
    let dir = meta_dir(docker_config, NAME);
    let file = dir.join("meta.json");
    if fs::read_to_string(&file).is_ok_and(|current| current == text) {
        return Ok(false);
    }
    fs::create_dir_all(&dir)?;
    // Whole or not at all: Docker may read it at any moment.
    let partial = dir.join("meta.json.partial");
    fs::write(&partial, text)?;
    fs::rename(&partial, &file)?;
    Ok(true)
}

/// Removes the context. Returns whether it was there.
pub fn remove(docker_config: &Path) -> io::Result<bool> {
    match fs::remove_dir_all(meta_dir(docker_config, NAME)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Where the context called `name` reaches its engine, such as
/// `unix:///var/run/docker.sock`. `None` without such a context.
pub fn host(docker_config: &Path, name: &str) -> io::Result<Option<String>> {
    match fs::read_to_string(meta_dir(docker_config, name).join("meta.json")) {
        Ok(text) => {
            let meta: serde_json::Value = serde_json::from_str(&text).map_err(io::Error::other)?;
            Ok(meta["Endpoints"]["docker"]["Host"]
                .as_str()
                .map(str::to_owned))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether Docker uses the context now (`docker context use hidecore`).
pub fn is_current(docker_config: &Path) -> bool {
    if std::env::var("DOCKER_CONTEXT").is_ok_and(|context| context == NAME) {
        return true;
    }
    fs::read_to_string(docker_config.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|config| config["currentContext"] == NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_layout_is_docker_s() {
        let dir = tempfile::tempdir().unwrap();
        let socket = Path::new("/Users/ana/.hidecore/run/docker.sock");
        assert!(install(dir.path(), socket).unwrap());
        // The folder `docker context create hidecore` makes: SHA-256 of the name.
        let meta = dir.path().join(
            "contexts/meta/27985886bfae9c68f3a7ade74cb795dc75d3485451edcb147e807d5c11e8e8c5/meta.json",
        );
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(meta).unwrap()).unwrap();
        assert_eq!(written["Name"], "hidecore");
        assert_eq!(
            written["Endpoints"]["docker"]["Host"],
            "unix:///Users/ana/.hidecore/run/docker.sock"
        );
        assert!(!install(dir.path(), socket).unwrap(), "nothing to change");
        assert!(remove(dir.path()).unwrap());
        assert!(!remove(dir.path()).unwrap());
    }
}
