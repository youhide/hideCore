//! The `hidecore` Docker context (ADR 0007), written straight into Docker's
//! context store so it exists even on a Mac without the `docker` command.
//! It becomes the current one at hideCore's first start (ADR 0030). From then on
//! switching is the user's choice, and what was current before is kept, to be
//! given back.
//!
//! The store keeps each context in `contexts/meta/<sha256 of its name>/
//! meta.json`, under `$DOCKER_CONFIG` or `~/.docker`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::paths::docker_host;
use hidecore_platform::ipc::BlockingStream;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::answer::shown;
use crate::remote::Address;

pub const NAME: &str = "hidecore";

/// Where Docker's own context `default` leads: on Linux to the Docker that a
/// distribution's or Docker's own packages install.
pub const DEFAULT: &str = if cfg!(windows) {
    r"\\.\pipe\docker_engine"
} else {
    "/var/run/docker.sock"
};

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
                "Host": docker_host(socket),
                "SkipTLSVerify": false,
            }
        }
    });
    write(docker_config, NAME, &meta)
}

/// Writes a context. Returns whether that changed anything.
fn write(docker_config: &Path, name: &str, meta: &serde_json::Value) -> io::Result<bool> {
    let text = serde_json::to_string(meta).map_err(io::Error::other)?;
    let dir = meta_dir(docker_config, name);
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

/// A context that leads to another computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Engine {
    pub name: String,
    /// As the context has it.
    pub host: String,
    /// Where that is, or why hideCore does not go there.
    pub address: Result<Address, String>,
    /// Whether it was made here, and so can be removed here.
    pub added: bool,
}

/// The contexts of other computers, in order (ADR 0039).
pub fn engines(docker_config: &Path) -> Vec<Engine> {
    let folders = fs::read_dir(docker_config.join("contexts").join("meta"));
    let mut all: Vec<_> = folders
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|folder| fs::read_to_string(folder.path().join("meta.json")).ok())
        .filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter_map(|meta| {
            let host = meta["Endpoints"]["docker"]["Host"].as_str()?;
            let address = if host.starts_with("ssh://") {
                Address::parse(host).map_err(|why| format!("hideCore cannot use it: {why}."))
            } else if host.starts_with("tcp://") {
                Err("hideCore goes to other computers over SSH only.".to_owned())
            } else {
                return None;
            };
            Some(Engine {
                name: meta["Name"]
                    .as_str()
                    .filter(|name| is_name(name))?
                    .to_owned(),
                host: shown(host),
                address,
                added: meta["Metadata"][MARK]["added"].as_bool() == Some(true),
            })
        })
        .collect();
    all.sort_by(|one, other| one.name.cmp(&other.name));
    all
}

/// What says that a context was made here, in its metadata. Docker keeps it.
const MARK: &str = "hideCore";

/// Whether Docker takes this as the name of a context.
pub fn is_name(name: &str) -> bool {
    name.len() > 1
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
}

/// Whether [`add`] could make a context of this name, or why not.
pub fn is_free(docker_config: &Path, name: &str) -> io::Result<()> {
    if !is_name(name) {
        return Err(io::Error::other(
            "A name has two letters or digits at least, and else only _ . + and -",
        ));
    }
    if name == "default" || meta_dir(docker_config, name).exists() {
        return Err(io::Error::other(format!(
            "Docker has a context called {name} already"
        )));
    }
    Ok(())
}

/// Makes a context for another computer, as `docker context create` does.
pub fn add(docker_config: &Path, name: &str, address: &Address) -> io::Result<()> {
    is_free(docker_config, name)?;
    write(
        docker_config,
        name,
        &json!({
            "Name": name,
            "Metadata": { "Description": "Added in hideCore", MARK: { "added": true } },
            "Endpoints": {
                "docker": { "Host": address.to_string(), "SkipTLSVerify": false }
            }
        }),
    )
    .map(drop)
}

/// Removes a context that was made here, and no other. Docker commands that went there go to
/// hideCore. Nothing happens on the other computer.
pub fn remove_added(docker_config: &Path, name: &str) -> io::Result<()> {
    let all = engines(docker_config);
    if !all.iter().any(|one| one.name == name && one.added) {
        return Err(io::Error::other(format!(
            "The context {name} was not made in hideCore"
        )));
    }
    // First: Docker fails on a context that is gone.
    if current(docker_config).as_deref() == Some(name) {
        let ours = matches!(host(docker_config, NAME), Ok(Some(_)));
        switch_to(docker_config, ours.then_some(NAME))?;
    }
    fs::remove_dir_all(meta_dir(docker_config, name))
}

/// Whether Docker uses the context now (`docker context use hidecore`).
pub fn is_current(docker_config: &Path) -> bool {
    if std::env::var("DOCKER_CONTEXT").is_ok_and(|context| context == NAME) {
        return true;
    }
    current(docker_config).as_deref() == Some(NAME)
}

/// The variable by which Docker commands go elsewhere, whatever its configuration
/// says.
pub fn overruled() -> Option<&'static str> {
    let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    if set("DOCKER_HOST").is_some() {
        return Some("DOCKER_HOST");
    }
    set("DOCKER_CONTEXT")
        .filter(|name| name != NAME)
        .map(|_| "DOCKER_CONTEXT")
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
    change(docker_config, |config| {
        match name {
            Some(name) => config.insert("currentContext".to_owned(), name.into()),
            None => config.remove("currentContext"),
        };
    })
}

/// Changes something in Docker's configuration. The rest of it stays.
pub fn change(
    docker_config: &Path,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> io::Result<()> {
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
    change(&mut config);
    // Indented with tabs, as Docker writes it.
    let mut text = Vec::new();
    let tabs = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut writer = serde_json::Serializer::with_formatter(&mut text, tabs);
    serde::Serialize::serialize(&config, &mut writer)?;
    crate::config::save(&file, &String::from_utf8(text).expect("JSON is text"))
}

/// What was current before hideCore's context, in hideCore's folder. That it is
/// there says that hideCore has been the current one.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Before {
    /// `None` is the default context.
    context: Option<String>,
}

fn before_file(data_dir: &Path) -> PathBuf {
    data_dir.join("docker-before.json")
}

fn before(data_dir: &Path) -> Option<Before> {
    let text = fs::read_to_string(before_file(data_dir)).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_default())
}

/// Whether Docker commands have gone to hideCore before. Until then its first start
/// takes them ([`take_once`]).
pub fn was_taken(data_dir: &Path) -> bool {
    before(data_dir).is_some()
}

/// Sends Docker commands to hideCore, and keeps where they went.
pub fn take(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    let context = current(docker_config);
    if context.as_deref() == Some(NAME) {
        if before(data_dir).is_some() {
            return Ok(());
        }
        return keep(data_dir, &Before::default());
    }
    switch_to(docker_config, Some(NAME))?;
    keep(data_dir, &Before { context })
}

fn keep(data_dir: &Path, before: &Before) -> io::Result<()> {
    let text = serde_json::to_string(before).map_err(io::Error::other)?;
    crate::config::save(&before_file(data_dir), &text)
}

/// The same, but only the first time: after that the user has chosen. Returns
/// whether it was the first.
pub fn take_once(docker_config: &Path, data_dir: &Path) -> io::Result<bool> {
    if was_taken(data_dir) {
        return Ok(false);
    }
    take(docker_config, data_dir)?;
    Ok(true)
}

/// Sends Docker commands where they went before hideCore: to the default context
/// if that one is gone, or nobody knows. Nothing happens if they go elsewhere.
pub fn give_back(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    if current(docker_config).as_deref() != Some(NAME) {
        return Ok(());
    }
    let context = before(data_dir).and_then(|before| before.context);
    let context = context.filter(|name| matches!(host(docker_config, name), Ok(Some(_))));
    switch_to(docker_config, context.as_deref())
}

/// Takes hideCore out of Docker's configuration. A next start is a first one
/// again, unless the user had gone to another engine: that still holds after an
/// upgrade, which removes the old version first.
pub fn withdraw(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    // First: Docker fails on a context that is gone.
    if current(docker_config).as_deref() == Some(NAME) {
        give_back(docker_config, data_dir)?;
        forget(data_dir)?;
    }
    remove(docker_config).map(drop)
}

fn forget(data_dir: &Path) -> io::Result<()> {
    match fs::remove_file(before_file(data_dir)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The context of the engine that the user has besides hideCore: the current one,
/// or what was current before. `None` for the default one, or if nobody knows.
pub fn others(docker_config: &Path, data_dir: &Path) -> Option<String> {
    match current(docker_config) {
        Some(name) if name == NAME => before(data_dir)?.context,
        context => context,
    }
}

/// Whether there is another engine to give the commands back to.
pub fn has_other(docker_config: &Path, data_dir: &Path) -> bool {
    before(data_dir).is_some_and(|before| match before.context {
        Some(name) => matches!(host(docker_config, &name), Ok(Some(_))),
        // A pipe is there while somebody listens, and no file.
        None if cfg!(windows) => BlockingStream::connect(DEFAULT).is_ok(),
        None => Path::new(DEFAULT).exists(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_is_taken_once_and_given_back() {
        let dir = tempfile::tempdir().unwrap();
        let (docker, data) = (dir.path().join("docker"), dir.path().join("data"));
        let other = meta_dir(&docker, "other");
        fs::create_dir_all(&other).unwrap();
        let meta = r#"{"Name":"other","Endpoints":{"docker":{"Host":"unix:///other"}}}"#;
        fs::write(other.join("meta.json"), meta).unwrap();
        switch_to(&docker, Some("other")).unwrap();

        assert!(!was_taken(&data));
        assert!(take_once(&docker, &data).unwrap());
        assert!(was_taken(&data));
        assert_eq!(current(&docker).as_deref(), Some(NAME));
        assert!(has_other(&docker, &data));
        assert_eq!(others(&docker, &data).as_deref(), Some("other"));

        // The user went back: the next start leaves that alone.
        give_back(&docker, &data).unwrap();
        assert_eq!(current(&docker).as_deref(), Some("other"));
        assert_eq!(others(&docker, &data).as_deref(), Some("other"));
        assert!(!take_once(&docker, &data).unwrap());
        assert_eq!(current(&docker).as_deref(), Some("other"));

        // And changed their mind; taking twice does not forget where it was.
        take(&docker, &data).unwrap();
        take(&docker, &data).unwrap();
        fs::remove_dir_all(&other).unwrap();
        assert!(!has_other(&docker, &data));
        give_back(&docker, &data).unwrap();
        assert_eq!(current(&docker), None);

        // Who went elsewhere stays there, also when hideCore leaves and returns.
        withdraw(&docker, &data).unwrap();
        assert!(!take_once(&docker, &data).unwrap());
        // Otherwise it begins anew.
        take(&docker, &data).unwrap();
        for _ in 0..2 {
            withdraw(&docker, &data).unwrap();
            assert_eq!(current(&docker), None);
        }
        assert!(take_once(&docker, &data).unwrap());
    }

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
    fn other_computers_are_listed_added_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let docker = dir.path().join("docker");
        assert_eq!(engines(&docker), []);
        install(&docker, Path::new("/run/hidecore.sock")).unwrap();
        let put = |name: &str, host: &str| {
            let endpoints = json!({ "docker": { "Host": host } });
            let meta = json!({ "Name": name, "Metadata": {}, "Endpoints": endpoints });
            write(&docker, name, &meta).unwrap();
        };
        put("nas", "ssh://ana@nas");
        put("old", "tcp://10.0.0.1:2375");
        put("evil", "ssh://-oProxyCommand=x");
        put("local", "unix:///other");
        // Nothing that Docker would make.
        put("a b\u{202e}", "ssh://ana@nas");
        let server = Address::parse("ssh://ana@server:2222").unwrap();
        add(&docker, "server", &server).unwrap();
        assert!(add(&docker, "nas", &server).is_err());
        for name in ["", "x", "-x", "a b", "default", "../x"] {
            assert!(add(&docker, name, &server).is_err(), "{name}");
        }

        let all = engines(&docker);
        let names: Vec<_> = all.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(names, ["evil", "nas", "old", "server"]);
        let usable: Vec<_> = all.iter().map(|one| one.address.is_ok()).collect();
        assert_eq!(usable, [false, true, false, true]);
        assert_eq!(all[3].address.as_ref().unwrap(), &server);
        assert!(all[3].added && !all[1].added);

        // Only what was made here, and Docker is not left without an engine.
        assert!(remove_added(&docker, "nas").is_err());
        switch_to(&docker, Some("server")).unwrap();
        remove_added(&docker, "server").unwrap();
        assert_eq!(current(&docker).as_deref(), Some(NAME));
        assert_eq!(engines(&docker).len(), 3);
        assert!(remove_added(&docker, "server").is_err());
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
        let pipe = Path::new(r"\\.\pipe\hidecore-docker-ana");
        assert!(install(dir.path(), pipe).unwrap());
        assert_eq!(
            host(dir.path(), NAME).unwrap().as_deref(),
            Some("npipe:////./pipe/hidecore-docker-ana")
        );
        assert_eq!(names(dir.path()), Vec::<String>::new());
        assert!(remove(dir.path()).unwrap());
        assert!(!remove(dir.path()).unwrap());
    }
}
