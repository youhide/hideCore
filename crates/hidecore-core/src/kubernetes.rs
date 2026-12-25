//! Kubernetes (ADR 0038): k3s on our Docker, off until somebody turns it on.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::guest::Protocol;
use crate::model::Lost;

/// The k3s that is run. It changes by hand, together with [`IMAGE`]: three things that it
/// does are not promised by anybody, and `scripts/check-kubernetes.sh` looks at each.
pub const VERSION: &str = "v1.37.4+k3s1";

/// Its image for every processor, by digest.
pub const IMAGE: &str = "docker.io/rancher/k3s:v1.37.4-k3s1@sha256:df13d70f3ae9f8b4fc60516ef6c78d6f7da7367e41016611ed9a7f2e9b804f9a";

/// The bytes that turning it on for the first time downloads: k3s, and then what it brings for
/// pods of its own, as they were on the day that [`VERSION`] was chosen.
pub const DOWNLOADS: (u64, u64) = (93_000_000, 40_000_000);

/// What the same takes on the disk.
pub const ON_DISK: u64 = 450_000_000;

/// The memory that runs the cluster without pods of the user's, about: as Activity shows it.
pub const MEMORY: u64 = 370_000_000;

/// What is done to turn it on, in order, as
/// [`Progress::Step`](crate::machine::Progress::Step) tells it. The first two only where k3s is
/// not there yet.
pub const DOWNLOADING: &str = "Downloading Kubernetes";
pub const UNPACKING: &str = "Unpacking it";
pub const STARTING: &str = "Starting Kubernetes";

/// `kubectl` of the same Kubernetes, for who has none: for each system and processor, as Rust
/// calls them, where it is below `https://dl.k8s.io/release/`, its bytes and its SHA-256.
pub const KUBECTL: [(&str, &str, &str, u64, &str); 6] = [
    (
        "macos",
        "x86_64",
        "v1.37.4/bin/darwin/amd64/kubectl",
        63_273_712,
        "c05ca5243893c412800aae8f5fbec76408775bc4df5bff20c0d174cc8a51f410",
    ),
    (
        "macos",
        "aarch64",
        "v1.37.4/bin/darwin/arm64/kubectl",
        59_660_194,
        "8d1fa50cc2f7d4bce004a0fd91c3e4d25cb4f8af4ba72c0ca2f6087c594b4e70",
    ),
    (
        "linux",
        "x86_64",
        "v1.37.4/bin/linux/amd64/kubectl",
        61_964_450,
        "dbb78632a3ce9f64c5dbe98bf4200d3063ef67f806745cdf95caf0e1497f4ca8",
    ),
    (
        "linux",
        "aarch64",
        "v1.37.4/bin/linux/arm64/kubectl",
        57_999_522,
        "266da77a984d697e61062c7e37ddfee81b95804913ea7e564a9188a04784d871",
    ),
    (
        "windows",
        "x86_64",
        "v1.37.4/bin/windows/amd64/kubectl.exe",
        63_541_760,
        "f167b827e2592ab050128d6d73c6d369fad6e6092b89c27ef1c48b923688acee",
    ),
    (
        "windows",
        "aarch64",
        "v1.37.4/bin/windows/arm64/kubectl.exe",
        58_638_336,
        "70169e0334a33371bd9581b30ccbc74fb74c862154c8695a3db13256c1608d17",
    ),
];

/// Where its API is inside of the engine.
pub const API_PORT: u16 = 6443;

/// What the cluster, its user and its context are called in a kubeconfig.
pub const NAME: &str = "hidecore";

/// The label of a pod's containers that says which pod.
pub const POD_LABEL: &str = "io.kubernetes.pod.uid";

/// The one that says in which namespace.
pub const NAMESPACE_LABEL: &str = "io.kubernetes.pod.namespace";

/// The one with the pod's name, and the one with the container's in it. The container that only
/// holds a pod together has [`NO_CONTAINER`] for that.
pub const NAME_LABEL: &str = "io.kubernetes.pod.name";
pub const CONTAINER_LABEL: &str = "io.kubernetes.container.name";
pub const NO_CONTAINER: &str = "POD";

/// Whether a namespace is Kubernetes' own.
pub fn is_system(namespace: &str) -> bool {
    matches!(namespace, "kube-system" | "kube-public" | "kube-node-lease")
}

/// The cluster, as the engine says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cluster {
    pub state: State,
    /// The pods of the user's that run.
    pub pods: u32,
    /// There is one, whether it is on or not.
    pub kept: bool,
    /// It is on, and stands still until it is used: nothing of the user's is in it.
    #[serde(default)]
    pub paused: bool,
}

/// What a cluster takes on the disk, in bytes, and deleting it gives back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    /// Its state, and the volumes in it.
    pub cluster: u64,
    /// k3s itself.
    pub program: u64,
    /// The images that Kubernetes brought for its own pods.
    pub images: u64,
}

impl Room {
    pub fn all(self) -> u64 {
        self.cluster + self.program + self.images
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum State {
    #[default]
    Off,
    Starting,
    On,
    /// It was to be on.
    Failed {
        why: String,
    },
}

/// The same, as clients see it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kubernetes {
    /// It is to be on whenever the engine runs.
    pub wanted: bool,
    /// The port of its API on this computer. `None` while it is not wanted, or without one.
    pub port: Option<u16>,
    /// As the engine last said.
    pub cluster: Cluster,
    /// What went wrong on this computer's side, such as with the user's kubeconfig.
    pub trouble: Option<String>,
    /// The ports of services that this computer has.
    #[serde(default)]
    pub ports: Vec<PortHere>,
}

/// A port of a service on this computer, where its loopback has it: a load balancer's own, or
/// the one that each node has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortHere {
    /// Its ID.
    pub service: String,
    pub namespace: String,
    pub name: String,
    /// The service's own.
    pub port: u16,
    /// This computer's.
    pub here: u16,
    pub protocol: Protocol,
    /// Why it does not answer here.
    pub lost: Option<Lost>,
}

/// What runs in the cluster, as its API says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contents {
    /// The API answered. Not so while the cluster is off or starting: that there is nothing
    /// says nothing then.
    pub known: bool,
    /// By namespace and name, as the services are.
    pub pods: Vec<Pod>,
    pub services: Vec<Service>,
    /// Why the API does not answer.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pod {
    pub id: String,
    pub namespace: String,
    pub name: String,
    /// In the words of Kubernetes, such as `CrashLoopBackOff`.
    pub state: String,
    pub level: Level,
    /// What Kubernetes says about a state that is not as it should be.
    pub why: Option<String>,
    /// It is Kubernetes' own, not the user's. A service has the same.
    pub system: bool,
    pub restarts: u32,
    /// Seconds since the Unix epoch.
    pub created: i64,
    /// What makes another one when this is deleted.
    pub owner: Option<Owner>,
    pub containers: Vec<PodContainer>,
}

/// What a pod's state means for the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// All of it runs, and is ready.
    Running,
    /// It is on its way, or going.
    Waiting,
    /// It did what it was for.
    Done,
    Failing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    /// Such as `Deployment`.
    pub kind: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodContainer {
    pub name: String,
    pub image: String,
    /// Docker's, once it was made there.
    pub id: Option<String>,
    pub running: bool,
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    pub namespace: String,
    pub name: String,
    /// `ClusterIP`, `NodePort`, `LoadBalancer` or `ExternalName`.
    pub kind: String,
    pub system: bool,
    /// Where the cluster's pods reach it. `None` for one that has no address of its own.
    pub address: Option<String>,
    pub ports: Vec<ServicePort>,
    /// The value of [`PORT_LABEL`](crate::domains::PORT_LABEL).
    #[serde(default)]
    pub pages: Option<String>,
    /// Seconds since the Unix epoch.
    pub created: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicePort {
    pub name: Option<String>,
    pub port: u16,
    /// `TCP`, `UDP` or `SCTP`.
    pub protocol: String,
    /// The one that each node has for it.
    pub node_port: Option<u16>,
}

/// By what a client knows the cluster, and the cluster its user: each in base64, as in a
/// kubeconfig.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub authority: String,
    pub certificate: String,
    pub key: String,
}

/// Never the key: messages are shown in errors.
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials")
    }
}

impl Credentials {
    /// Those in a kubeconfig that k3s wrote.
    pub fn of(kubeconfig: &str) -> Option<Self> {
        let value = |key: &str| {
            let value = kubeconfig
                .lines()
                .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix(':'))?
                .trim();
            let base64 = |byte: u8| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte);
            (!value.is_empty() && value.bytes().all(base64)).then(|| value.to_owned())
        };
        Some(Self {
            authority: value("certificate-authority-data")?,
            certificate: value("client-certificate-data")?,
            key: value("client-key-data")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_k3s_writes() {
        let text = "apiVersion: v1\nclusters:\n- cluster:\n    certificate-authority-data: \
                    QQ==\n    server: https://127.0.0.1:6443\n  name: hidecore\nusers:\n- name: \
                    hidecore\n  user:\n    client-certificate-data: Qg==\n    \
                    client-key-data: Qw==\n";
        let found = Credentials::of(text).unwrap();
        assert_eq!(
            [found.authority, found.certificate, found.key],
            ["QQ==", "Qg==", "Qw=="]
        );
        assert_eq!(Credentials::of(&text.replace("Qw==", "\"\"")), None);
        assert_eq!(Credentials::of("half"), None);
    }

    #[test]
    fn the_key_is_in_no_message() {
        let secret = Credentials {
            authority: "one".into(),
            certificate: "two".into(),
            key: "three".into(),
        };
        assert_eq!(format!("{secret:?}"), "Credentials");
    }

    #[test]
    fn the_image_is_of_that_version() {
        assert!(IMAGE.contains(&format!(":{}@sha256:", VERSION.replace('+', "-"))));
    }

    #[test]
    fn kubectl_is_of_the_same_kubernetes() {
        let version = VERSION.split('+').next().unwrap();
        for (_, _, place, _, hash) in KUBECTL {
            assert_eq!(place.split('/').next(), Some(version));
            assert_eq!(hash.len(), 64);
        }
        assert!(IMAGE.contains(&VERSION.replace('+', "-")));
    }
}
