//! Making containers: a new one of an image, and one again with other settings.
//!
//! Docker cannot change what a container was made with. Another takes its place, with all
//! that was not changed as it was, and the old one is only deleted once the new one runs.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use hidecore_core::shared::Shared;
use serde_json::{Map, Value, json};

use crate::answer::TELL;
use crate::command_line;
use crate::docker::{Engine, Payload, text};
use crate::logs::Lines;
use crate::model::array;
use crate::work::Worker;

/// What a container is made with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewContainer {
    /// Empty, Docker chooses it.
    pub name: String,
    pub image: String,
    pub ports: Vec<Published>,
    pub mounts: Vec<Mount>,
    pub variables: Vec<Variable>,
    /// Docker's default one without a name.
    pub network: Option<String>,
    pub restart: Restart,
}

/// A port of the container, and where it is on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    /// The address that it is only on, or nothing.
    pub address: String,
    /// Empty, Docker chooses one.
    pub host: String,
    pub container: u16,
    /// `tcp`, `udp` or `sctp`.
    pub protocol: String,
}

impl Published {
    /// From what the user wrote: `8080`, `127.0.0.1:8080` or nothing, and `80` or `53/udp`.
    pub fn parse(host: &str, container: &str) -> Result<Self, String> {
        let (host, container) = (host.trim(), container.trim());
        let (number, protocol) = container.split_once('/').unwrap_or((container, "tcp"));
        let protocol = protocol.to_ascii_lowercase();
        let number = port(number).filter(|_| matches!(&*protocol, "tcp" | "udp" | "sctp"));
        let number = number.ok_or_else(|| {
            format!("“{container}” is not a port of the container, such as 80 or 53/udp")
        })?;
        let (address, host) = host.rsplit_once(':').unwrap_or(("", host));
        // Of several, Docker takes the first that is free.
        let is_port = match host.split_once('-') {
            Some((first, last)) => port(first).is_some() && port(last).is_some(),
            None => host.is_empty() || port(host).is_some(),
        };
        let address = address.trim_start_matches('[').trim_end_matches(']');
        if !is_port || !(address.is_empty() || address.parse::<std::net::IpAddr>().is_ok()) {
            return Err(format!(
                "“{host}” is not a port of this computer, such as 8080 or 127.0.0.1:8080"
            ));
        }
        Ok(Self {
            address: address.to_owned(),
            host: host.to_owned(),
            container: number,
            protocol,
        })
    }

    /// As [`Self::parse`] reads it, for this computer and for the container.
    pub fn texts(&self) -> (String, String) {
        let host = match self.address.as_str() {
            "" => self.host.clone(),
            address if address.contains(':') => format!("[{address}]:{}", self.host),
            address => format!("{address}:{}", self.host),
        };
        let container = match self.protocol.as_str() {
            "tcp" => self.container.to_string(),
            protocol => format!("{}/{protocol}", self.container),
        };
        (host, container)
    }

    fn key(&self) -> String {
        format!("{}/{}", self.container, self.protocol)
    }
}

fn port(text: &str) -> Option<u16> {
    let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|port| is_number && *port > 0)
}

/// A folder of this computer, or a volume, and where the container has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    /// An absolute path, or the name of a volume. Docker makes a volume that is missing.
    pub source: String,
    pub target: String,
    pub read_only: bool,
    /// The name to ask Docker by for the folder, where that is another
    /// ([`NewContainer::find_folders`]).
    pub name: Option<String>,
}

impl Mount {
    /// From what the user wrote. `~` is the home folder.
    pub fn parse(source: &str, target: &str, read_only: bool) -> Result<Self, String> {
        let (source, target) = (source.trim(), target.trim());
        if source.is_empty() {
            return Err(format!("What {target} is in the container is missing"));
        }
        let source = match (source.strip_prefix('~'), std::env::home_dir()) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
                let home = home.to_string_lossy().into_owned();
                format!("{}{rest}", home.trim_end_matches(['/', '\\']))
            }
            _ => source.to_owned(),
        };
        if !is_path(&source) && source.contains(['/', '\\', ':']) {
            return Err(format!(
                "“{source}” is neither the whole path of a folder nor the name of a volume"
            ));
        }
        if !target.starts_with('/') || target.trim_matches('/').is_empty() {
            return Err(format!(
                "“{target}” is not a path in the container, such as /data"
            ));
        }
        Ok(Self {
            source,
            target: target.to_owned(),
            read_only,
            name: None,
        })
    }

    pub fn is_folder(&self) -> bool {
        is_path(&self.source)
    }

    /// One of the `Binds`, which are `source:target:options`.
    fn of_bind(bind: &str) -> Option<Self> {
        // The colon of a drive is part of a Windows path.
        let drive = if is_path(bind) && !bind.starts_with('/') {
            2
        } else {
            0
        };
        let (source, rest) = bind.split_at(drive + bind[drive..].find(':')?);
        let mut rest = rest[1..].split(':');
        Some(Self {
            source: source.to_owned(),
            target: rest.next()?.to_owned(),
            read_only: rest.any(|options| options.split(',').any(|one| one == "ro")),
            name: None,
        })
    }

    /// One of the `Mounts` that is a folder or a volume with a name.
    fn of_mount(mount: &Value) -> Option<Self> {
        let source = text(&mount["Source"]);
        let is_known = matches!(mount["Type"].as_str(), Some("bind" | "volume"));
        (is_known && !source.is_empty()).then(|| Self {
            source,
            target: text(&mount["Target"]),
            read_only: mount["ReadOnly"].as_bool().unwrap_or(false),
            name: None,
        })
    }

    /// Whether the user has it as the other, whatever Docker is asked for.
    fn is(&self, other: &Self) -> bool {
        let source = self.source == other.source;
        source && self.target == other.target && self.read_only == other.read_only
    }

    fn to_json(&self) -> Value {
        json!({
            "Type": if self.is_folder() { "bind" } else { "volume" },
            "Source": self.name.as_ref().unwrap_or(&self.source),
            "Target": self.target,
            "ReadOnly": self.read_only,
        })
    }
}

/// Whether it is the whole path of a folder, on any system.
fn is_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.starts_with('/')
        || text.starts_with(r"\\")
        || matches!(bytes, [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// A variable of the environment. Its value may be a secret: it is in no error, and not in
/// what `Debug` writes.
#[derive(Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
}

impl fmt::Debug for Variable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}=…", self.name)
    }
}

impl Variable {
    fn of(text: &str) -> Self {
        let (name, value) = text.split_once('=').unwrap_or((text, ""));
        Self {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    fn to_text(&self) -> String {
        format!("{}={}", self.name, self.value)
    }
}

/// When Docker starts it again by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Restart {
    #[default]
    Never,
    OnFailure,
    UnlessStopped,
    Always,
}

impl Restart {
    fn name(self) -> &'static str {
        match self {
            Self::Never => "no",
            Self::OnFailure => "on-failure",
            Self::UnlessStopped => "unless-stopped",
            Self::Always => "always",
        }
    }

    fn read(name: &str) -> Self {
        let all = [Self::OnFailure, Self::UnlessStopped, Self::Always];
        let found = all.into_iter().find(|one| one.name() == name);
        found.unwrap_or_default()
    }
}

impl NewContainer {
    /// What is wrong with it, before Docker is asked: Docker's own words on a variable
    /// have its value in them.
    pub fn check(&self) -> Result<(), String> {
        if self.image.trim().is_empty() {
            return Err("It needs an image, such as nginx".to_owned());
        }
        let mut names = BTreeSet::new();
        for Variable { name, value } in &self.variables {
            if name.is_empty() {
                return Err("A variable has no name".to_owned());
            }
            if name.contains(['=', '\0']) || value.contains('\0') {
                return Err("A variable has a character that it cannot have".to_owned());
            }
            if !names.insert(name) {
                return Err(format!("The variable {name} is there twice"));
            }
        }
        let mut targets = BTreeSet::new();
        for mount in &self.mounts {
            if !targets.insert(mount.target.trim_end_matches('/')) {
                return Err(format!("{} is there twice in the container", mount.target));
            }
        }
        Ok(())
    }

    /// Finds the names of its folders for the engine. The error is what is wrong with one.
    /// It looks at the disk.
    pub fn find_folders(&mut self, shared: &Shared) -> Result<(), String> {
        for mount in self.mounts.iter_mut().filter(|mount| mount.is_folder()) {
            let name = shared.find(&mount.source)?;
            mount.name = (name != mount.source).then_some(name);
        }
        Ok(())
    }

    /// What Docker is asked for.
    fn request(&self) -> Value {
        let mut request = json!({
            "Image": self.image.trim(),
            "HostConfig": {
                "Mounts": self.mounts.iter().map(Mount::to_json).collect::<Vec<_>>(),
                "RestartPolicy": { "Name": self.restart.name() },
            },
        });
        set_ports(&mut request, &self.ports);
        set_variables(&mut request, &self.variables);
        if let Some(network) = &self.network {
            request["HostConfig"]["NetworkMode"] = network.as_str().into();
        }
        request
    }
}

fn set_ports(request: &mut Value, ports: &[Published]) {
    let mut exposed = match request["ExposedPorts"].take() {
        Value::Object(exposed) => exposed,
        _ => Map::new(),
    };
    let mut bindings = Map::new();
    for port in ports {
        exposed.insert(port.key(), json!({}));
        let binding = json!({ "HostIp": port.address, "HostPort": port.host });
        let of_port = bindings.entry(port.key()).or_insert_with(|| json!([]));
        of_port.as_array_mut().expect("made here").push(binding);
    }
    request["ExposedPorts"] = exposed.into();
    request["HostConfig"]["PortBindings"] = bindings.into();
}

fn set_variables(request: &mut Value, variables: &[Variable]) {
    let variables: Vec<_> = variables.iter().map(Variable::to_text).collect();
    request["Env"] = variables.into();
}

/// A name with the tag that Docker means without one.
fn with_tag(image: &str) -> String {
    let image = image.trim();
    let last = image.rsplit('/').next().unwrap_or_default();
    if last.contains([':', '@']) {
        image.to_owned()
    } else {
        format!("{image}:latest")
    }
}

/// Whether the image is here, or has to be pulled first.
pub fn has_image(engine: &Engine, image: &str) -> io::Result<bool> {
    let image = image.trim();
    Ok(engine.find(&format!("/images/{image}/json"))?.is_some())
}

/// Pulls an image. `socket` is the engine's, for Docker's own command line: it knows the
/// registries the user is logged in to.
pub fn pull(
    engine: &Engine,
    socket: &Path,
    image: &str,
    platform: Option<&str>,
    worker: &Worker,
) -> io::Result<()> {
    let image = with_tag(image);
    worker.step(format!("Pulling {image}"));
    let mut query = vec![("fromImage", image.as_str())];
    query.extend(platform.map(|platform| ("platform", platform)));
    let pulled = engine
        .stream("POST", "/images/create", &query, Payload::Nothing)
        .and_then(|answer| worker.follow(answer));
    let Err(refused) = pulled else {
        return Ok(());
    };
    if worker.is_stopped() || !wants_login(&refused.to_string()) {
        return Err(refused);
    }
    let mut command = command_line::docker(socket);
    command.arg("pull");
    if let Some(platform) = platform {
        command.args(["--platform", platform]);
    }
    match worker.run(command.arg("--").arg(&image)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(refused),
        result => result,
    }
}

/// Whether a registry refused somebody it does not know.
pub(crate) fn wants_login(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    let signs = [
        "denied",
        "unauthorized",
        "authentication",
        "authorization",
        "credentials",
        "toomanyrequests",
    ];
    signs.iter().any(|sign| error.contains(sign))
}

/// Makes a container of an image that is here, starts it, and returns its ID. One that
/// cannot be started does not stay.
pub fn run(engine: &Engine, new: &NewContainer) -> io::Result<String> {
    new.check().map_err(invalid)?;
    let id = create(engine, new.name.trim(), None, &new.request())?;
    if let Err(error) = act(engine, &id, "start") {
        let _ = delete(engine, &id, true);
        return Err(error);
    }
    Ok(id)
}

fn invalid(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

fn create(
    engine: &Engine,
    name: &str,
    platform: Option<&str>,
    request: &Value,
) -> io::Result<String> {
    let mut query = Vec::new();
    if !name.is_empty() {
        query.push(("name", name));
    }
    query.extend(platform.map(|platform| ("platform", platform)));
    let made = engine.post("/containers/create", &query, Payload::Json(request))?;
    Ok(text(&made["Id"]))
}

fn act(engine: &Engine, id: &str, what: &str) -> io::Result<()> {
    let path = format!("/containers/{id}/{what}");
    engine.post(&path, &[], Payload::Nothing).map(drop)
}

/// With `volumes`, also those without a name that are only its own.
fn delete(engine: &Engine, id: &str, volumes: bool) -> io::Result<()> {
    let volumes = if volumes { "1" } else { "0" };
    let query = [("force", "1"), ("v", volumes)];
    engine.delete(&format!("/containers/{id}"), &query)
}

pub fn pause(engine: &Engine, id: &str) -> io::Result<()> {
    act(engine, id, "pause")
}

pub fn rename(engine: &Engine, id: &str, name: &str) -> io::Result<()> {
    let path = format!("/containers/{id}/rename");
    let query = [("name", name.trim())];
    engine.post(&path, &query, Payload::Nothing).map(drop)
}

/// What a container was made with, for the user to change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub made_with: NewContainer,
    /// Whether it goes as soon as it stops (`--rm`): it cannot wait for another to take
    /// its place.
    pub removes_itself: bool,
}

pub fn settings(engine: &Engine, id: &str) -> io::Result<Settings> {
    Old::read(engine, id).map(|old| Settings {
        removes_itself: old.removes_itself(),
        made_with: old.made_with,
    })
}

/// A container as Docker has it.
struct Old {
    id: String,
    is_up: bool,
    is_paused: bool,
    platform: Option<String>,
    /// What would make it again, without what its image has by itself.
    request: Value,
    made_with: NewContainer,
    /// The volumes without a name, and where it has them.
    unnamed: Vec<Mount>,
}

/// Docker's own networks, where containers have no names.
fn is_builtin(network: &str) -> bool {
    matches!(network, "bridge" | "host" | "none") || network.starts_with("container:")
}

impl Old {
    fn read(engine: &Engine, id: &str) -> io::Result<Self> {
        let value = engine.get(&format!("/containers/{id}/json"), &[])?;
        // Without the image nobody knows what was of it: then it all is the container's.
        let image = engine.find(&format!("/images/{}/json", text(&value["Image"])))?;
        Ok(Self::of(&value, &image.unwrap_or_default()["Config"]))
    }

    fn of(value: &Value, image: &Value) -> Self {
        let id = text(&value["Id"]);
        let mut request = value["Config"].clone();
        without_the_images(&mut request, image);
        let host = &value["HostConfig"];
        let network = match text(&host["NetworkMode"]).as_str() {
            "" | "default" | "bridge" => None,
            network => Some(network.to_owned()),
        };
        // Not the user's: the start of its ID, or that of what it shares it with.
        let shares =
            matches!(&network, Some(name) if name == "host" || name.starts_with("container:"));
        let own = request["Hostname"]
            .as_str()
            .map(|name| id.starts_with(name));
        if own != Some(false) || shares || host["UTSMode"] == "host" {
            remove(&mut request, "Hostname");
        }
        request["HostConfig"] = host.clone();
        // `/db:/web/alias` is asked for as `db:alias`.
        let links = array(&host["Links"]).iter().filter_map(|link| {
            let link = text(link);
            let (other, alias) = link.split_once(':')?;
            let alias = alias.rsplit('/').next()?;
            Some(format!("{}:{alias}", other.trim_start_matches('/')))
        });
        request["HostConfig"]["Links"] = links.collect::<Vec<_>>().into();
        let networks = value["NetworkSettings"]["Networks"].as_object();
        let endpoints: Map<_, _> = networks
            .into_iter()
            .flatten()
            .filter(|(name, _)| !is_builtin(name))
            .map(|(name, endpoint)| {
                let mut asked = Map::new();
                // The rest is what Docker gave it.
                for key in ["IPAMConfig", "Links", "Aliases", "DriverOpts", "GwPriority"] {
                    asked.insert(key.to_owned(), endpoint[key].clone());
                }
                (name.clone(), asked.into())
            })
            .collect();
        request["NetworkingConfig"] = json!({ "EndpointsConfig": endpoints });

        let binds = array(&host["Binds"]).iter();
        let binds = binds.filter_map(|bind| Mount::of_bind(bind.as_str()?));
        let mounts = array(&host["Mounts"]).iter().filter_map(Mount::of_mount);
        let mounts: Vec<_> = binds.chain(mounts).collect();
        let is_named = |target: &str| mounts.iter().any(|mount| mount.target == target);
        let unnamed = array(&value["Mounts"])
            .iter()
            .filter(|mount| mount["Type"] == "volume")
            .map(|mount| Mount {
                source: text(&mount["Name"]),
                target: text(&mount["Destination"]),
                read_only: mount["RW"] == false,
                name: None,
            })
            .filter(|mount| !is_named(&mount.target))
            .collect();
        let ports = host["PortBindings"].as_object().into_iter().flatten();
        let ports = ports.flat_map(|(key, bindings)| {
            let (number, protocol) = key.split_once('/').unwrap_or((key, "tcp"));
            let number = number.parse().unwrap_or_default();
            array(bindings).iter().map(move |binding| Published {
                address: text(&binding["HostIp"]),
                host: text(&binding["HostPort"]),
                container: number,
                protocol: protocol.to_owned(),
            })
        });
        let variables = array(&request["Env"]).iter();
        let variables = variables.filter_map(Value::as_str).map(Variable::of);
        let platform = &value["ImageManifestDescriptor"]["platform"];
        let platform = platform["architecture"].as_str().map(|architecture| {
            let mut platform = format!("{}/{architecture}", text(&platform["os"]));
            if let Some(variant) = value["ImageManifestDescriptor"]["platform"]["variant"].as_str()
            {
                platform.push('/');
                platform.push_str(variant);
            }
            platform
        });
        let made_with = NewContainer {
            name: text(&value["Name"]).trim_start_matches('/').to_owned(),
            image: text(&value["Config"]["Image"]),
            ports: ports.collect(),
            mounts,
            variables: variables.collect(),
            network,
            restart: Restart::read(&text(&host["RestartPolicy"]["Name"])),
        };
        Self {
            is_up: value["State"]["Running"] == true,
            is_paused: value["State"]["Paused"] == true,
            id,
            platform,
            request,
            made_with,
            unnamed,
        }
    }

    fn removes_itself(&self) -> bool {
        self.request["HostConfig"]["AutoRemove"] == true
    }

    /// What makes it again as `new` has it. What was not changed stays as it is written,
    /// also what [`NewContainer`] knows nothing of.
    fn request_for(&self, new: &NewContainer) -> Value {
        let old = &self.made_with;
        let mut request = self.request.clone();
        request["Image"] = new.image.trim().into();
        if new.ports != old.ports {
            // Those it only published are exposed no longer.
            if let Some(exposed) = request["ExposedPorts"].as_object_mut() {
                exposed.retain(|key, _| old.ports.iter().all(|port| port.key() != *key));
            }
            set_ports(&mut request, &new.ports);
        }
        set_variables(&mut request, &new.variables);
        self.set_mounts(&mut request, new);
        let host = &mut request["HostConfig"];
        if new.restart != old.restart {
            host["RestartPolicy"] = json!({ "Name": new.restart.name() });
        }
        if new.network != old.network {
            let network = new.network.as_deref().unwrap_or("bridge");
            host["NetworkMode"] = network.into();
            // As where Docker has no default network.
            remove(&mut request, "NetworkDisabled");
            let endpoints = &mut request["NetworkingConfig"]["EndpointsConfig"];
            let endpoints = endpoints.as_object_mut().expect("made here");
            let left = old.network.as_ref().and_then(|old| endpoints.remove(old));
            if is_builtin(network) {
                // One that shares another's network can be in no other.
                if network != "bridge" {
                    endpoints.clear();
                }
            } else {
                // The others go on finding it by the same names.
                let aliases = left.map(|left| left["Aliases"].clone());
                let joined = json!({ "Aliases": aliases });
                endpoints.entry(network).or_insert(joined);
            }
        }
        request
    }

    fn set_mounts(&self, request: &mut Value, new: &NewContainer) {
        let stays = |mount: Option<Mount>| {
            mount.is_some_and(|mount| new.mounts.iter().any(|one| one.is(&mount)))
        };
        let host = &mut request["HostConfig"];
        let binds = array(&host["Binds"]).iter();
        let binds = binds.filter(|bind| stays(bind.as_str().and_then(Mount::of_bind)));
        let binds: Vec<_> = binds.cloned().collect();
        let is_new_there = |target: &str| new.mounts.iter().any(|one| one.target == target);
        let mounts = array(&host["Mounts"]).iter();
        let mounts = mounts.filter(|mount| match Mount::of_mount(mount) {
            Some(known) => stays(Some(known)),
            // One without a name comes back below, with its files.
            None => mount["Type"] != "volume" && !is_new_there(&text(&mount["Target"])),
        });
        let mut mounts: Vec<_> = mounts.cloned().collect();
        let added = new.mounts.iter();
        let added = added.filter(|mount| !self.made_with.mounts.iter().any(|one| one.is(mount)));
        mounts.extend(added.map(Mount::to_json));
        let unnamed = self.unnamed.iter();
        let unnamed = unnamed.filter(|mount| !is_new_there(&mount.target));
        mounts.extend(unnamed.map(Mount::to_json));
        host["Binds"] = binds.into();
        host["Mounts"] = mounts.into();
    }
}

fn remove(object: &mut Value, key: &str) {
    if let Some(object) = object.as_object_mut() {
        object.remove(key);
    }
}

/// Takes out of a container's `Config` what its image gave it, for another image to give
/// its own.
fn without_the_images(config: &mut Value, image: &Value) {
    let is_the_images = |config: &Value, key: &str| config[key] == image[key];
    // Docker takes the image's arguments only together with its entry point.
    let arguments = is_the_images(config, "Cmd");
    if is_the_images(config, "Entrypoint") && (arguments || !array(&config["Cmd"]).is_empty()) {
        remove(config, "Entrypoint");
        if arguments {
            remove(config, "Cmd");
        }
    }
    for key in ["WorkingDir", "User", "StopSignal", "Healthcheck", "Shell"] {
        if is_the_images(config, key) {
            remove(config, key);
        }
    }
    let of_image = array(&image["Env"]);
    if let Some(variables) = config["Env"].as_array_mut() {
        variables.retain(|variable| !of_image.contains(variable));
    }
    for key in ["Labels", "ExposedPorts", "Volumes"] {
        if let Some(own) = config[key].as_object_mut() {
            own.retain(|name, value| image[key].get(name) != Some(value));
        }
    }
}

/// How long the new one is watched before the old one goes.
const WATCHED: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(100);

/// Makes a container again as `new` has it, and starts it. The old one goes once that
/// runs; until then a failure, or a stop, brings it back as it was.
///
/// Its volumes stay, also those without a name. A fixed MAC address does not: Docker does
/// not tell it from one it gave itself.
pub fn make_again(
    engine: &Engine,
    socket: &Path,
    id: &str,
    new: &NewContainer,
    worker: &Worker,
) -> io::Result<()> {
    new.check().map_err(invalid)?;
    let old = Old::read(engine, id)?;
    if old.removes_itself() {
        return Err(io::Error::other(
            "it goes as soon as it stops, and so before another is there",
        ));
    }
    // Another image may not be there for the same processor.
    let same_image = new.image.trim() == old.made_with.image;
    let platform = old.platform.as_deref().filter(|_| same_image);
    if !has_image(engine, &new.image)? {
        pull(engine, socket, &new.image, platform, worker)?;
    }
    // Docker would say so only as it starts, with the old one stopped.
    let network = new.network.as_ref().filter(|name| !is_builtin(name));
    if let Some(network) = network {
        engine.get(&format!("/networks/{network}"), &[])?;
    }
    stop_here(worker)?;
    worker.step("Creating the new one");
    let name = old.made_with.name.as_str();
    let wanted = Some(new.name.trim()).filter(|name| !name.is_empty());
    let wanted = wanted.unwrap_or(name);
    // With the name of another it fails here, where nothing has changed.
    let short = old.id.get(..12).unwrap_or(&old.id);
    let is_same = wanted == name;
    let first = if is_same {
        format!("{name}-next-{short}")
    } else {
        wanted.to_owned()
    };
    let made = create(engine, &first, platform, &old.request_for(new))?;
    let aside = is_same.then(|| format!("{name}-before-{short}"));
    let swapped = swap(engine, &old, &made, aside.as_deref(), worker);
    let Err(error) = swapped else {
        // Its volumes without a name are the new one's now.
        return delete(engine, &old.id, false).map_err(|error| {
            let left = aside.as_deref().unwrap_or(name);
            io::Error::other(format!(
                "the new one runs, but the old one is still there as {left}: {error}"
            ))
        });
    };
    match bring_back(engine, &old, &made, aside.is_some()) {
        Ok(()) if error.kind() == io::ErrorKind::Interrupted => Err(error),
        Ok(()) => Err(io::Error::other(format!("{error}. The old one is back"))),
        Err(back) => Err(io::Error::other(format!(
            "{error}. The old one could not be brought back, and is there as {}: {back}",
            aside.as_deref().unwrap_or(name)
        ))),
    }
}

fn stop_here(worker: &Worker) -> io::Result<()> {
    if worker.is_stopped() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

/// Puts the new one in the place of the old, which is there under the name `aside`.
fn swap(
    engine: &Engine,
    old: &Old,
    made: &str,
    aside: Option<&str>,
    worker: &Worker,
) -> io::Result<()> {
    if old.is_up {
        // Both want the same ports.
        worker.step("Stopping the old one");
        act(engine, &old.id, "stop")?;
    }
    stop_here(worker)?;
    if let Some(aside) = aside {
        rename(engine, &old.id, aside)?;
        rename(engine, made, &old.made_with.name)?;
    }
    worker.step("Starting the new one");
    act(engine, made, "start")?;
    let deadline = Instant::now() + WATCHED;
    while Instant::now() < deadline {
        stop_here(worker)?;
        let state = engine.get(&format!("/containers/{made}/json"), &[])?;
        let state = &state["State"];
        let code = state["ExitCode"].as_i64().unwrap_or(0);
        if state["Restarting"] == true || (state["Running"] != true && code != 0) {
            let _ = last_words(engine, made, worker);
            return Err(io::Error::other(format!(
                "the new one ended at once with exit code {code}"
            )));
        }
        if state["Running"] != true {
            break;
        }
        thread::sleep(LOOK);
    }
    Ok(())
}

/// Shows what a container wrote before it goes.
fn last_words(engine: &Engine, id: &str, worker: &Worker) -> io::Result<()> {
    let details = engine.get(&format!("/containers/{id}/json"), &[])?;
    let query = [("stdout", "1"), ("stderr", "1"), ("tail", "100")];
    let path = format!("/containers/{id}/logs");
    // A hundred lines, unless the engine means something else by that.
    const MOST: u64 = 16 << 20;
    let output = engine.stream_within(&path, &query, TELL)?.take(MOST);
    let mut lines = Lines::default();
    let mut said = Vec::new();
    if details["Config"]["Tty"] == true {
        let mut bytes = Vec::new();
        { output }.read_to_end(&mut bytes)?;
        said.extend(lines.push(false, &bytes));
    } else {
        crate::docker::Frames::new(io::BufReader::new(output)).read(|is_error, bytes| {
            said.extend(lines.push(is_error, bytes));
            Ok(())
        })?;
    }
    said.extend(lines.finish());
    for line in said {
        worker.say(line.text);
    }
    Ok(())
}

fn bring_back(engine: &Engine, old: &Old, made: &str, renamed: bool) -> io::Result<()> {
    delete(engine, made, true)?;
    if renamed {
        let path = format!("/containers/{}/json", old.id);
        let now = text(&engine.get(&path, &[])?["Name"]);
        if now.trim_start_matches('/') != old.made_with.name {
            rename(engine, &old.id, &old.made_with.name)?;
        }
    }
    if old.is_up {
        act(engine, &old.id, "start")?;
    }
    if old.is_paused {
        pause(engine, &old.id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_as_the_user_writes_them() {
        for (host, container) in [
            ("8080", "80"),
            ("", "80"),
            ("127.0.0.1:8080", "53/udp"),
            ("[::1]:8080", "80"),
            ("8000-8010", "80"),
            ("127.0.0.1:", "80"),
        ] {
            let port = Published::parse(host, container).unwrap();
            assert_eq!(port.texts(), (host.to_owned(), container.to_owned()));
        }
        for (host, container) in [
            ("8080", ""),
            ("8080", "0"),
            ("8080", "80/icmp"),
            ("8080", "+80"),
            ("70000", "80"),
            ("web", "80"),
            ("localhost:80", "80"),
            ("8080:80", "80"),
        ] {
            assert!(
                Published::parse(host, container).is_err(),
                "{host} {container}"
            );
        }
    }

    #[test]
    fn a_mount_is_a_folder_or_a_volume() {
        let folder = Mount::parse("/srv/site", "/site", true).unwrap();
        assert!(folder.is_folder() && folder.read_only);
        assert!(!Mount::parse("data", "/data", false).unwrap().is_folder());
        assert!(
            Mount::parse(r"C:\site", "/site", false)
                .unwrap()
                .is_folder()
        );
        let home = Mount::parse("~/site", "/site", false).unwrap();
        assert!(home.source.ends_with("/site") && !home.source.contains('~'));
        for (source, target) in [("", "/x"), ("./site", "/x"), ("data", "x"), ("data", "/")] {
            assert!(Mount::parse(source, target, false).is_err(), "{source}");
        }
        let bind = |text| Mount::of_bind(text).unwrap();
        assert_eq!(bind("/a:/b"), Mount::parse("/a", "/b", false).unwrap());
        assert_eq!(bind("db:/b:z,ro"), Mount::parse("db", "/b", true).unwrap());
        assert_eq!(bind(r"C:\a:/b:rw").source, r"C:\a");
        assert_eq!(Mount::of_bind("/only"), None);
    }

    #[test]
    fn a_secret_is_in_no_error() {
        let secret = |name: &str, value: &str| Variable {
            name: name.into(),
            value: value.into(),
        };
        let with = |variables: Vec<Variable>| NewContainer {
            image: "nginx".into(),
            variables,
            ..NewContainer::default()
        };
        for wrong in [
            with(vec![secret("", "hunter2")]),
            with(vec![secret("A=B", "hunter2")]),
            with(vec![secret("A", "hunter2\0")]),
            with(vec![secret("A", "hunter2"), secret("A", "hunter3")]),
        ] {
            assert!(!wrong.check().unwrap_err().contains("hunter"));
            assert!(!format!("{wrong:?}").contains("hunter"));
        }
        assert!(with(vec![secret("A", "a=b")]).check().is_ok());
    }

    #[test]
    fn a_name_without_a_tag_is_the_latest() {
        assert_eq!(with_tag("nginx"), "nginx:latest");
        assert_eq!(with_tag("localhost:5000/web"), "localhost:5000/web:latest");
        assert_eq!(with_tag("web:1"), "web:1");
        assert_eq!(with_tag("web@sha256:1"), "web@sha256:1");
    }

    /// As Docker 29 answers, with what matters here.
    fn inspected() -> (Value, Value) {
        let image = json!({
            "Env": ["PATH=/bin", "VERSION=1"], "Cmd": ["serve"], "Entrypoint": ["/entry"],
            "WorkingDir": "/", "Labels": { "by": "them" }, "ExposedPorts": { "80/tcp": {} },
        });
        let container = json!({
            "Id": "0123456789abcdef", "Name": "/web",
            "State": { "Running": true, "Paused": false },
            "Config": {
                "Hostname": "0123456789ab", "Image": "web:1",
                "Env": ["TOKEN=x=y", "PATH=/bin", "VERSION=1"],
                "Cmd": ["serve", "--fast"], "Entrypoint": ["/entry"], "WorkingDir": "/",
                "Labels": { "by": "them", "mine": "yes" },
                "ExposedPorts": { "80/tcp": {}, "90/tcp": {}, "91/tcp": {} },
            },
            "HostConfig": {
                "NetworkMode": "shop",
                "Binds": ["/srv:/srv:ro,z", "/cache"],
                "Mounts": [
                    { "Type": "volume", "Source": "db", "Target": "/db",
                      "VolumeOptions": { "NoCopy": true } },
                    { "Type": "tmpfs", "Target": "/tmp" },
                ],
                "PortBindings": { "90/tcp": [{ "HostIp": "", "HostPort": "9000" }] },
                "RestartPolicy": { "Name": "on-failure", "MaximumRetryCount": 3 },
                "Links": ["/db:/web/store"], "CapAdd": ["NET_ADMIN"],
            },
            "Mounts": [
                { "Type": "bind", "Source": "/srv", "Destination": "/srv", "RW": false },
                { "Type": "volume", "Name": "db", "Destination": "/db", "RW": true },
                { "Type": "volume", "Name": "feed", "Destination": "/cache", "RW": true },
            ],
            "NetworkSettings": { "Networks": {
                "shop": { "Aliases": ["web"], "IPAddress": "10.0.0.2", "IPAMConfig": null },
                "logs": { "Aliases": null, "IPAMConfig": { "IPv4Address": "10.1.0.9" } },
            } },
        });
        (container, image)
    }

    #[test]
    fn what_was_not_changed_stays_as_it_was() {
        let (container, image) = inspected();
        let old = Old::of(&container, &image);
        let made_with = &old.made_with;
        assert_eq!(made_with.variables.len(), 1, "{made_with:?}");
        assert_eq!(made_with.variables[0].value, "x=y");
        assert_eq!(made_with.mounts.len(), 2);
        assert_eq!(made_with.network.as_deref(), Some("shop"));

        let same = old.request_for(made_with);
        assert_eq!(same["Env"], json!(["TOKEN=x=y"]));
        assert_eq!(same["Cmd"], json!(["serve", "--fast"]));
        assert_eq!(same["Labels"], json!({ "mine": "yes" }));
        for of_image in ["Entrypoint", "WorkingDir", "Hostname"] {
            assert_eq!(same.get(of_image), None, "{of_image}");
        }
        let host = &same["HostConfig"];
        assert_eq!(host["Binds"], json!(["/srv:/srv:ro,z"]));
        assert_eq!(host["Mounts"][0], container["HostConfig"]["Mounts"][0]);
        assert_eq!(host["Mounts"][1]["Type"], "tmpfs");
        // The volume Docker named keeps its files.
        assert_eq!(host["Mounts"][2]["Source"], "feed");
        assert_eq!(host["RestartPolicy"]["MaximumRetryCount"], 3);
        assert_eq!(host["CapAdd"], json!(["NET_ADMIN"]));
        assert_eq!(host["Links"], json!(["db:store"]));
        let networks = &same["NetworkingConfig"]["EndpointsConfig"];
        assert_eq!(networks["shop"]["Aliases"], json!(["web"]));
        assert_eq!(networks["shop"].get("IPAddress"), None);
        assert_eq!(networks["logs"]["IPAMConfig"]["IPv4Address"], "10.1.0.9");
    }

    #[test]
    fn docker_is_asked_by_the_name_that_the_engine_has() {
        let (container, image) = inspected();
        let old = Old::of(&container, &image);
        let mut new = old.made_with.clone();
        new.mounts
            .push(Mount::parse("/SHOP", "/shop", false).unwrap());
        for mount in new.mounts.iter_mut().filter(|mount| mount.is_folder()) {
            mount.name = Some("/shop".into());
        }
        let request = old.request_for(&new);
        let host = &request["HostConfig"];
        // What the user left alone stays as it is written.
        assert_eq!(host["Binds"], json!(["/srv:/srv:ro,z"]));
        let added = array(&host["Mounts"]).iter();
        let added: Vec<_> = added.filter(|mount| mount["Type"] == "bind").collect();
        assert_eq!(added.len(), 1, "{added:?}");
        assert_eq!(added[0]["Source"], "/shop");
        assert_eq!(new.mounts.last().unwrap().source, "/SHOP");
    }

    #[test]
    fn what_was_changed_takes_the_place_of_what_was() {
        let (container, image) = inspected();
        let old = Old::of(&container, &image);
        let mut new = old.made_with.clone();
        new.image = "web:2".into();
        new.ports = vec![Published::parse("8080", "80").unwrap()];
        new.mounts = vec![
            Mount::parse("/srv", "/srv", false).unwrap(),
            Mount::parse("spare", "/cache", false).unwrap(),
        ];
        new.network = Some("other".into());
        new.restart = Restart::Always;
        let request = old.request_for(&new);
        assert_eq!(request["Image"], "web:2");
        let ports = |key: &str| request["ExposedPorts"].get(key).is_some();
        assert!(ports("80/tcp") && ports("91/tcp") && !ports("90/tcp"));
        let host = &request["HostConfig"];
        assert_eq!(
            host["PortBindings"],
            json!({ "80/tcp": [{ "HostIp": "", "HostPort": "8080" }] })
        );
        assert_eq!(host["Binds"], json!([]));
        let mounts: Vec<_> = array(&host["Mounts"])
            .iter()
            .map(|mount| (text(&mount["Source"]), text(&mount["Target"])))
            .collect();
        let is_there =
            |source: &str, target: &str| mounts.contains(&(source.into(), target.into()));
        assert!(is_there("", "/tmp") && is_there("/srv", "/srv") && is_there("spare", "/cache"));
        assert_eq!(mounts.len(), 3, "{mounts:?}");
        assert_eq!(host["RestartPolicy"], json!({ "Name": "always" }));
        assert_eq!(host["NetworkMode"], "other");
        let networks = &request["NetworkingConfig"]["EndpointsConfig"];
        assert!(networks.get("shop").is_none() && networks.get("logs").is_some());
        assert_eq!(networks["other"]["Aliases"], json!(["web"]));

        // Alone in the network of the host.
        new.network = Some("host".into());
        let request = old.request_for(&new);
        assert_eq!(request["NetworkingConfig"]["EndpointsConfig"], json!({}));
    }
}
