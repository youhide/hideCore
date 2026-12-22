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

/// The names of all contexts but hideCore's, in order.
pub fn names(docker_config: &Path) -> Vec<String> {
    let folders = fs::read_dir(docker_config.join("contexts").join("meta"));
    let mut names: Vec<_> = folders
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|folder| fs::read_to_string(folder.path().join("meta.json")).ok())
        .filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter_map(|meta| Some(meta["Name"].as_str()?.to_owned()))
        .filter(|name| name != NAME)
        .collect();
    names.sort();
    names
}

/// Whether Docker uses the context now (`docker context use hidecore`).
pub fn is_current(docker_config: &Path) -> bool {
    if std::env::var("DOCKER_CONTEXT").is_ok_and(|context| context == NAME) {
        return true;
    }
    current(docker_config).as_deref() == Some(NAME)
}

/// The context that Docker's configuration names. `None` for the default.
pub fn current(docker_config: &Path) -> Option<String> {
    let text = fs::read_to_string(docker_config.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = config["currentContext"].as_str()?;
    (!name.is_empty() && name != "default").then(|| name.to_owned())
}

/// Does what `docker context use` does, also where there is no `docker`:
/// `None` is the default context. The rest of the configuration stays.
pub fn switch_to(docker_config: &Path, name: Option<&str>) -> io::Result<()> {
    let file = docker_config.join("config.json");
    let mut config: serde_json::Map<String, serde_json::Value> = match fs::read_to_string(&file) {
        // Docker takes an empty file, too.
        Ok(text) if text.trim().is_empty() => serde_json::Map::new(),
        // One that Docker cannot read either is not to be written over.
        Ok(text) => serde_json::from_str(&text).map_err(|error| {
            io::Error::other(format!("{} is not right: {error}", file.display()))
        })?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(error) => return Err(error),
    };
    match name {
        Some(name) => config.insert("currentContext".to_owned(), name.into()),
        None => config.remove("currentContext"),
    };
    // Indented with tabs, as Docker writes it.
    let mut text = Vec::new();
    let tabs = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut writer = serde_json::Serializer::with_formatter(&mut text, tabs);
    serde::Serialize::serialize(&config, &mut writer)?;
    crate::config::save(&file, &String::from_utf8(text).expect("JSON is text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_keeps_the_rest_of_the_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let docker = dir.path().join("docker");
        // Without a configuration, or a folder for it.
        switch_to(&docker, Some(NAME)).unwrap();
        assert!(is_current(&docker));
        switch_to(&docker, None).unwrap();
        assert_eq!(current(&docker), None);

        let file = docker.join("config.json");
        let mine = r#"{"credsStore": "osxkeychain", "currentContext": "orbstack",
            "auths": {"ghcr.io": {}}}"#;
        fs::write(&file, mine).unwrap();
        assert_eq!(current(&docker).as_deref(), Some("orbstack"));
        switch_to(&docker, Some(NAME)).unwrap();
        let config: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(config["currentContext"], NAME);
        assert_eq!(config["credsStore"], "osxkeychain");
        assert!(config["auths"]["ghcr.io"].is_object());

        fs::write(&file, "{ broken").unwrap();
        assert!(switch_to(&docker, Some(NAME)).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
    }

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
        assert_eq!(names(dir.path()), Vec::<String>::new());
        assert!(remove(dir.path()).unwrap());
        assert!(!remove(dir.path()).unwrap());
    }
}
