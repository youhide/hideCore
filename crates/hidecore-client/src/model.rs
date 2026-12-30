//! What the engine holds, as clients show it: read from Docker's answers
//! once, so that no view looks into JSON.

use std::collections::BTreeMap;

use hidecore_core::costs::held;
use hidecore_core::domains::{PORT_LABEL, PROJECT_LABEL as PROJECT, Site, is_in_project};
use hidecore_core::kubernetes::{CONTAINER_LABEL, NAME_LABEL, NO_CONTAINER, POD_LABEL};
use serde_json::Value;

use crate::answer::{marked, shown};

/// Compose writes these on everything it makes.
const SERVICE: &str = "com.docker.compose.service";
const DEPENDS_ON: &str = "com.docker.compose.depends_on";
const ONE_OFF: &str = "com.docker.compose.oneoff";
const FOLDER: &str = "com.docker.compose.project.working_dir";
const FILES: &str = "com.docker.compose.project.config_files";
const VARIABLES: &str = "com.docker.compose.project.environment_file";
/// Docker writes this on the volumes it names itself.
const ANONYMOUS: &str = "com.docker.volume.anonymous";

pub type Labels = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContainerState {
    Running,
    Paused,
    Restarting,
    Created,
    Exited,
    /// Being removed, or beyond repair.
    Dead,
}

impl ContainerState {
    fn read(state: &str) -> Self {
        match state {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "restarting" => Self::Restarting,
            "created" => Self::Created,
            "exited" => Self::Exited,
            _ => Self::Dead,
        }
    }

    /// Whether it has processes, so that it can be stopped.
    pub fn is_up(self) -> bool {
        matches!(self, Self::Running | Self::Paused | Self::Restarting)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Starting,
    Healthy,
    Unhealthy,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Port {
    pub container: u16,
    /// `tcp`, `udp` or `sctp`.
    pub protocol: String,
    /// The port on this machine, when it is published.
    pub host: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub image_id: String,
    pub state: ContainerState,
    /// How it ended, for one that did.
    pub exit_code: Option<i32>,
    pub health: Option<Health>,
    /// Seconds since the Unix epoch.
    pub created: i64,
    pub ports: Vec<Port>,
    /// The named volumes it mounts.
    pub volumes: Vec<String>,
    pub networks: Vec<String>,
    pub labels: Labels,
}

impl Container {
    pub(crate) fn read(value: &Value) -> Self {
        let status = text(&value["Status"]);
        let mut ports: Vec<_> = array(&value["Ports"]).iter().filter_map(port).collect();
        // Once for IPv4 and once for IPv6, usually.
        ports.sort();
        ports.dedup();
        Self {
            id: text(&value["Id"]),
            name: array(&value["Names"])
                .first()
                .map(text)
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_owned(),
            image: text(&value["Image"]),
            image_id: text(&value["ImageID"]),
            state: ContainerState::read(&text(&value["State"])),
            exit_code: exit_code(&status),
            health: health(&status),
            created: value["Created"].as_i64().unwrap_or(0),
            ports,
            volumes: array(&value["Mounts"])
                .iter()
                .filter(|mount| mount["Type"] == "volume")
                .map(|mount| text(&mount["Name"]))
                .collect(),
            networks: value["NetworkSettings"]["Networks"]
                .as_object()
                .map(|networks| networks.keys().map(|name| shown(name)).collect())
                .unwrap_or_default(),
            labels: labels(&value["Labels"]),
        }
    }

    /// The Compose project it belongs to.
    pub fn project(&self) -> Option<&str> {
        self.labels.get(PROJECT).map(String::as_str)
    }

    /// Its service in that project.
    pub fn service(&self) -> Option<&str> {
        self.labels.get(SERVICE).map(String::as_str)
    }

    /// The pod that it is of. It is Kubernetes' then, which makes and deletes it, and none of
    /// the containers that the user has with Docker.
    pub fn pod(&self) -> Option<InPod<'_>> {
        let label = |label| self.labels.get(label).map(String::as_str);
        let container = label(CONTAINER_LABEL).filter(|name| *name != NO_CONTAINER);
        Some(InPod {
            id: label(POD_LABEL)?,
            name: label(NAME_LABEL).unwrap_or_default(),
            container,
        })
    }

    /// What to call it: one of a pod by that, as Kubernetes' own names for them say little.
    pub fn title(&self) -> &str {
        self.pod().map_or(&self.name, |pod| pod.name)
    }

    /// What gives its pages a name (ADR 0021), as the guest's agent tells the
    /// daemon.
    pub fn site(&self) -> Site {
        let tcp = self.ports.iter().filter(|port| port.protocol == "tcp");
        Site {
            id: self.id.clone(),
            name: self.name.clone(),
            project: self.project().map(str::to_owned),
            service: self.service().map(str::to_owned),
            created: self.created,
            ports: tcp.map(|port| port.container).collect(),
            label: self.labels.get(PORT_LABEL).cloned(),
            // Only the daemon asks.
            returns: false,
            machine: None,
            namespace: None,
        }
    }

    /// The services it needs before it starts, and what of each:
    /// `db:service_healthy:false,…`.
    pub fn depends_on(&self) -> impl Iterator<Item = (&str, Condition)> {
        self.labels
            .get(DEPENDS_ON)
            .into_iter()
            .flat_map(|services| services.split(','))
            .filter_map(|service| {
                let mut parts = service.split(':');
                let name = parts.next().filter(|name| !name.is_empty())?;
                let condition = match parts.next() {
                    Some("service_healthy") => Condition::Healthy,
                    Some("service_completed_successfully") => Condition::Completed,
                    _ => Condition::Started,
                };
                Some((name, condition))
            })
    }

    /// Whether `docker compose run` made it, for one command: it is not one
    /// of the project's services.
    pub fn is_one_off(&self) -> bool {
        self.labels
            .get(ONE_OFF)
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    }
}

/// Where a container is in Kubernetes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InPod<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// What it is called there. `None` for the one that only holds the pod together.
    pub container: Option<&'a str>,
}

/// Takes the containers out of the projects that only the labels of their images name.
pub(crate) fn leave_projects(containers: &mut [Container], images: &[Image]) {
    for container in containers.iter_mut().filter(|one| one.project().is_some()) {
        let image = images.iter().find(|image| image.id == container.image_id);
        let own = is_in_project(
            |label| container.labels.get(label).map(String::as_str),
            |label| image?.labels.get(label).map(String::as_str),
        );
        if !own {
            container.labels.remove(PROJECT);
            container.labels.remove(SERVICE);
        }
    }
}

/// What a service must have reached before another that needs it starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Started,
    Healthy,
    /// It ended, and well.
    Completed,
}

/// A Compose project: the containers with its name on them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    /// The folder it was started from.
    pub folder: Option<String>,
    /// Its Compose files, the later over the earlier.
    pub files: Vec<String>,
    /// The files with its variables, where it was started with others than `.env`.
    pub variables: Vec<String>,
    /// In the order of the list they came from.
    pub containers: Vec<Container>,
}

impl Project {
    /// The projects among `containers`, by name.
    pub fn all(containers: &[Container]) -> Vec<Self> {
        let mut projects: BTreeMap<&str, Vec<Container>> = BTreeMap::new();
        for container in containers {
            if let Some(name) = container.project() {
                projects.entry(name).or_default().push(container.clone());
            }
        }
        projects
            .into_iter()
            .map(|(name, containers)| {
                let label = |label: &str| {
                    let mut all = containers.iter();
                    all.find_map(|container| container.labels.get(label).cloned())
                };
                let list = |name: &str| {
                    let list = label(name).unwrap_or_default();
                    let list = list.split(',').map(str::trim);
                    let list = list.filter(|one| !one.is_empty()).map(str::to_owned);
                    list.collect()
                };
                Self {
                    name: name.to_owned(),
                    folder: label(FOLDER),
                    files: list(FILES),
                    variables: list(VARIABLES),
                    containers,
                }
            })
            .collect()
    }

    pub fn running(&self) -> usize {
        self.containers
            .iter()
            .filter(|container| container.state.is_up())
            .count()
    }

    /// Its containers in steps: each needs only services of earlier ones.
    /// What waits for itself, which Compose does not allow, comes last.
    ///
    /// What each one waits for besides is in its
    /// [`depends_on`](Container::depends_on).
    pub fn steps(&self) -> Vec<Vec<&Container>> {
        let mut left: Vec<_> = self.containers.iter().collect();
        let mut steps = Vec::new();
        while !left.is_empty() {
            let waits = |container: &Container| {
                container.depends_on().any(|(service, _)| {
                    left.iter()
                        .any(|other| other.service() == Some(service) && other.id != container.id)
                })
            };
            let (later, now): (Vec<_>, Vec<_>) = left.iter().partition(|one| waits(one));
            if now.is_empty() {
                steps.push(later);
                break;
            }
            steps.push(now);
            left = later;
        }
        steps
    }
}

/// `Exited (137) 2 hours ago`.
fn exit_code(status: &str) -> Option<i32> {
    let code = status.strip_prefix("Exited (")?;
    code.split(')').next()?.parse().ok()
}

/// `Up 5 minutes (healthy)`, or `(health: starting)`.
fn health(status: &str) -> Option<Health> {
    if !status.starts_with("Up ") {
        None
    } else if status.ends_with("(healthy)") {
        Some(Health::Healthy)
    } else if status.ends_with("(unhealthy)") {
        Some(Health::Unhealthy)
    } else if status.ends_with("(health: starting)") {
        Some(Health::Starting)
    } else {
        None
    }
}

fn port(value: &Value) -> Option<Port> {
    let number = |value: &Value| value.as_u64().and_then(|port| u16::try_from(port).ok());
    Some(Port {
        container: number(&value["PrivatePort"])?,
        protocol: text(&value["Type"]),
        host: number(&value["PublicPort"]),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub id: String,
    /// Empty for an image nothing names any more.
    pub tags: Vec<String>,
    /// Bytes.
    pub size: u64,
    pub created: i64,
    pub labels: Labels,
}

impl Image {
    pub(crate) fn read(value: &Value) -> Self {
        Self {
            id: text(&value["Id"]),
            tags: array(&value["RepoTags"])
                .iter()
                .map(text)
                .filter(|tag| !tag.contains("<none>"))
                .collect(),
            size: value["Size"].as_u64().unwrap_or(0),
            created: value["Created"].as_i64().unwrap_or(0),
            labels: labels(&value["Labels"]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    /// As Docker writes it: RFC 3339.
    pub created: String,
    pub labels: Labels,
    /// Its files are on another computer, or only there while a container has them.
    pub is_elsewhere: bool,
}

impl Volume {
    pub(crate) fn read(value: &Value) -> Self {
        Self {
            name: text(&value["Name"]),
            driver: text(&value["Driver"]),
            created: text(&value["CreatedAt"]),
            labels: labels(&value["Labels"]),
            // As the engine sees it (ADR 0051).
            is_elsewhere: value["Driver"] != "local" || !value["Options"]["device"].is_null(),
        }
    }

    /// Whether Docker named it itself, for one container.
    pub fn is_anonymous(&self) -> bool {
        self.labels.contains_key(ANONYMOUS)
    }

    pub fn project(&self) -> Option<&str> {
        self.labels.get(PROJECT).map(String::as_str)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub subnets: Vec<String>,
    /// Whether its containers reach nothing outside of it.
    pub internal: bool,
    pub labels: Labels,
}

impl Network {
    pub(crate) fn read(value: &Value) -> Self {
        Self {
            id: text(&value["Id"]),
            name: text(&value["Name"]),
            driver: text(&value["Driver"]),
            subnets: array(&value["IPAM"]["Config"])
                .iter()
                .map(|config| text(&config["Subnet"]))
                .filter(|subnet| !subnet.is_empty())
                .collect(),
            internal: value["Internal"].as_bool().unwrap_or(false),
            labels: labels(&value["Labels"]),
        }
    }

    /// Docker's own networks, which cannot be deleted.
    pub fn is_builtin(&self) -> bool {
        matches!(self.name.as_str(), "bridge" | "host" | "none")
    }

    pub fn project(&self) -> Option<&str> {
        self.labels.get(PROJECT).map(String::as_str)
    }
}

/// What only a closer look at one container tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    pub command: String,
    pub working_dir: String,
    /// As Docker writes them: RFC 3339, or the year 1 for never.
    pub started: String,
    pub finished: String,
    pub restart_policy: String,
    pub mounts: Vec<MountPoint>,
    /// In the container's order. A variable without a value has an empty one.
    pub environment: Vec<(String, String)>,
    /// Its address in each network.
    pub addresses: Vec<(String, String)>,
    /// Whether it has a terminal: its logs are then one stream.
    pub terminal: bool,
    /// All of it, indented.
    pub inspect: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountPoint {
    /// A folder of this machine, or a volume's name.
    pub source: String,
    pub target: String,
    /// `bind`, `volume` or `tmpfs`.
    pub kind: String,
    pub writable: bool,
}

impl Details {
    pub(crate) fn read(value: &Value) -> Self {
        let config = &value["Config"];
        let words = std::iter::once(whole(&value["Path"]))
            .chain(array(&value["Args"]).iter().map(whole))
            .filter(|word| !word.is_empty());
        Self {
            command: words.collect::<Vec<_>>().join(" "),
            working_dir: text(&config["WorkingDir"]),
            started: text(&value["State"]["StartedAt"]),
            finished: text(&value["State"]["FinishedAt"]),
            restart_policy: text(&value["HostConfig"]["RestartPolicy"]["Name"]),
            mounts: array(&value["Mounts"])
                .iter()
                .map(|mount| {
                    let name = text(&mount["Name"]);
                    MountPoint {
                        source: if name.is_empty() {
                            text(&mount["Source"])
                        } else {
                            name
                        },
                        target: text(&mount["Destination"]),
                        kind: text(&mount["Type"]),
                        writable: mount["RW"].as_bool().unwrap_or(true),
                    }
                })
                .collect(),
            environment: array(&config["Env"])
                .iter()
                .map(|variable| {
                    let variable = whole(variable);
                    match variable.split_once('=') {
                        Some((name, value)) => (name.to_owned(), value.to_owned()),
                        None => (variable, String::new()),
                    }
                })
                .collect(),
            addresses: value["NetworkSettings"]["Networks"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(network, its)| (shown(network), text(&its["IPAddress"])))
                .filter(|(_, address)| !address.is_empty())
                .collect(),
            terminal: config["Tty"].as_bool().unwrap_or(false),
            inspect: marked(&serde_json::to_string_pretty(value).unwrap_or_default()),
        }
    }
}

/// What a container uses, at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// 1.0 is one CPU, all of it.
    pub cpus: f64,
    /// Bytes that it holds, without the copies of files the kernel can take back.
    pub memory: u64,
}

impl Usage {
    /// Docker sends each sample with the one before it. `None` for the first,
    /// which has nothing to compare to, and once the container stopped.
    pub(crate) fn read(value: &Value) -> Option<Self> {
        let number = |value: &Value| value.as_u64();
        let (now, before) = (&value["cpu_stats"], &value["precpu_stats"]);
        let used = number(&now["cpu_usage"]["total_usage"])?
            .checked_sub(number(&before["cpu_usage"]["total_usage"])?)?;
        let system =
            number(&now["system_cpu_usage"])?.checked_sub(number(&before["system_cpu_usage"])?)?;
        if system == 0 {
            return None;
        }
        let cpus = number(&now["online_cpus"]).unwrap_or(1).max(1);
        let memory = &value["memory_stats"];
        Some(Self {
            cpus: used as f64 / system as f64 * cpus as f64,
            memory: memory_held(memory)?,
        })
    }
}

/// A string field as it may be shown, empty when it is missing.
fn text(value: &Value) -> String {
    shown(value.as_str().unwrap_or_default())
}

/// [`text`], for what may be long and is no use without its end.
fn whole(value: &Value) -> String {
    marked(value.as_str().unwrap_or_default())
}

pub(crate) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn labels(value: &Value) -> Labels {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| (marked(name), whole(value)))
        .collect()
}

/// What a container holds, from Docker's `memory_stats`, counted as the agent
/// counts it ([`held`]).
pub(crate) fn memory_held(stats: &Value) -> Option<u64> {
    let current = stats["usage"].as_u64()?;
    let stats = &stats["stats"];
    Some(held(current, |name| {
        // As the first version of control groups has it, which older servers use.
        let old = match name {
            "file" => "total_cache",
            "shmem" => "total_shmem",
            _ => name,
        };
        stats[name].as_u64().or_else(|| stats[old].as_u64())
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn memory_of_both_versions_of_control_groups() {
        let new = json!({ "usage": 1000, "stats": { "file": 500, "shmem": 20, "cache": 1 } });
        assert_eq!(memory_held(&new), Some(520));
        let old = json!({ "usage": 1000, "stats": {
            "cache": 400, "total_cache": 500, "total_shmem": 20,
        } });
        assert_eq!(memory_held(&old), Some(520));
        assert_eq!(memory_held(&json!({})), None);
    }

    #[test]
    fn what_an_engine_says_is_shown_as_it_is() {
        let turned = "a\u{202e}b";
        let long = "x".repeat(10_000);
        let container = Container::read(&json!({
            "Names": [format!("/{turned}")],
            "Labels": { "long": long, turned: "\u{1b}[2J" },
            "NetworkSettings": { "Networks": { turned: {} } },
        }));
        assert_eq!(container.name, "a<U+202E>b");
        assert_eq!(container.labels["long"], long);
        assert_eq!(container.labels["a<U+202E>b"], "<U+001B>[2J");
        // The same as the network's own, or it would seem that nothing uses that.
        let network = Network::read(&json!({ "Name": turned }));
        assert_eq!(container.networks, [network.name]);
        let details = Details::read(&json!({ "Name": turned, "Config": { "Env": ["A=\u{7}"] } }));
        assert_eq!(details.environment, [("A".into(), "<U+0007>".into())]);
        assert!(details.inspect.contains("a<U+202E>b"));
    }

    #[test]
    fn an_image_does_not_join_a_project() {
        let compose = json!({ PROJECT: "shop", SERVICE: "web", "x": "y" });
        let read = |image: &str| {
            Container::read(&json!({ "Names": ["/a"], "ImageID": image, "Labels": compose }))
        };
        let image = |id: &str, labels: &Value| Image::read(&json!({ "Id": id, "Labels": labels }));
        let images = [image("plain", &json!({})), image("posing", &compose)];
        let mut containers = [read("plain"), read("posing"), read("gone")];
        leave_projects(&mut containers, &images);
        let projects = containers.each_ref().map(Container::project);
        assert_eq!(projects, [Some("shop"), None, Some("shop")]);
        assert_eq!(containers[1].service(), None);
        assert_eq!(containers[1].labels["x"], "y");
    }

    #[test]
    fn a_container_from_docker_s_list() {
        let container = Container::read(&json!({
            "Id": "abc", "Names": ["/shop-db-1"], "Image": "postgres:18", "State": "running",
            "Status": "Up 3 minutes (healthy)", "Created": 5,
            "Ports": [
                { "IP": "0.0.0.0", "PrivatePort": 5432, "PublicPort": 15432, "Type": "tcp" },
                { "IP": "::", "PrivatePort": 5432, "PublicPort": 15432, "Type": "tcp" },
                { "PrivatePort": 80, "Type": "tcp" },
            ],
            "Mounts": [
                { "Type": "volume", "Name": "shop_db" },
                { "Type": "bind", "Source": "/x" },
            ],
            "NetworkSettings": { "Networks": { "shop_default": {} } },
            "Labels": { PROJECT: "shop", SERVICE: "db" },
        }));
        assert_eq!(container.name, "shop-db-1");
        assert_eq!(container.state, ContainerState::Running);
        assert_eq!(container.health, Some(Health::Healthy));
        assert_eq!(container.project(), Some("shop"));
        assert_eq!(container.service(), Some("db"));
        assert_eq!(container.volumes, ["shop_db"]);
        assert_eq!(container.networks, ["shop_default"]);
        let ports: Vec<_> = container
            .ports
            .iter()
            .map(|port| (port.container, port.host))
            .collect();
        assert_eq!(ports, [(80, None), (5432, Some(15432))]);
    }

    #[test]
    fn what_a_status_says() {
        assert_eq!(exit_code("Exited (137) 2 hours ago"), Some(137));
        assert_eq!(exit_code("Up 2 hours"), None);
        assert_eq!(
            health("Up 1 second (health: starting)"),
            Some(Health::Starting)
        );
        assert_eq!(health("Up 1 second (unhealthy)"), Some(Health::Unhealthy));
        assert_eq!(health("Up 1 second (Paused)"), None);
    }

    #[test]
    fn a_project_in_the_order_it_needs() {
        let container = |service: &str, project: &str, needs: &str| {
            Container::read(&json!({
                "Id": service, "State": "running", "Status": "Up 1 second",
                "Labels": { PROJECT: project, SERVICE: service, DEPENDS_ON: needs },
            }))
        };
        let projects = Project::all(&[
            container("web", "shop", "api:service_started:false"),
            container(
                "api",
                "shop",
                "db:service_healthy:false,cache:service_started:true",
            ),
            container("db", "shop", ""),
            container("other", "blog", "gone:service_started:false"),
            container("cache", "shop", ""),
        ]);
        let steps = |project: &Project| -> Vec<Vec<String>> {
            let steps = project.steps();
            steps
                .iter()
                .map(|step| step.iter().map(|one| one.id.clone()).collect())
                .collect()
        };
        assert_eq!(projects.len(), 2);
        assert_eq!(steps(&projects[0]), [["other"]]);
        assert_eq!(
            steps(&projects[1]),
            [vec!["db", "cache"], vec!["api"], vec!["web"]]
        );
        let api = &projects[1].containers;
        let api = api.iter().find(|one| one.id == "api").unwrap();
        assert_eq!(
            api.depends_on().collect::<Vec<_>>(),
            [("db", Condition::Healthy), ("cache", Condition::Started)]
        );
        // Not from Compose, but it must end.
        let circle = Project::all(&[container("a", "x", "b::"), container("b", "x", "a::")]);
        assert_eq!(steps(&circle[0]), [["a", "b"]]);
    }

    #[test]
    fn a_missing_list_is_an_empty_one() {
        // Docker writes null for an empty list in many places.
        let image = Image::read(&json!({ "Id": "x", "RepoTags": null, "Labels": null }));
        assert!(image.tags.is_empty() && image.labels.is_empty());
    }

    #[test]
    fn usage_compares_two_samples() {
        let sample = |used: u64, system: u64| {
            json!({
                "cpu_stats": {
                    "cpu_usage": { "total_usage": used }, "system_cpu_usage": system,
                    "online_cpus": 4,
                },
                "precpu_stats": {
                    "cpu_usage": { "total_usage": 100 }, "system_cpu_usage": 1000,
                },
                "memory_stats": { "usage": 700, "stats": { "file": 200 } },
            })
        };
        let usage = Usage::read(&sample(600, 2000)).unwrap();
        assert_eq!((usage.cpus, usage.memory), (2.0, 500));
        assert_eq!(Usage::read(&sample(600, 1000)), None);
        assert_eq!(Usage::read(&json!({ "cpu_stats": {} })), None);
    }
}
