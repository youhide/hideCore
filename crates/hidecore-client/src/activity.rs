//! What the running containers use together and one by one, looked at from
//! time to time while somebody wants to see it.
//!
//! Docker can push a sample a second for each container, over a connection
//! each. Here one thread asks for all of them in turn, less often, and works
//! out the rates between two looks. Of another computer, which may be far, several
//! are asked for at once, and less often still.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_core::costs::{Cost, Costs, Inside};
use hidecore_core::protocol::{ClientMessage, ServerMessage};

use serde_json::Value;

use crate::control::Client;
use crate::docker::Engine;
use crate::live::Snapshot;
use crate::model::{array, memory_held};
use crate::time::Time;

/// Between two looks, here and at another computer.
pub(crate) const EVERY: Duration = Duration::from_secs(2);
pub(crate) const FAR_EVERY: Duration = Duration::from_secs(5);
/// Between the first two, so that the numbers do not take long to come.
pub(crate) const FIRST: Duration = Duration::from_millis(500);
/// An answer takes milliseconds, unless the VM froze meanwhile.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How many containers of another computer are asked for at once.
const AT_ONCE: usize = 8;

/// What a container used between two looks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    /// 1.0 is one processor, all of it.
    pub cpus: f64,
    /// Bytes that it holds (ADR 0026).
    pub memory: u64,
    /// Bytes a second, from and to its networks.
    pub received: f64,
    pub sent: f64,
    /// Bytes a second, from and to the disk.
    pub read: f64,
    pub written: f64,
}

impl Load {
    fn add(&mut self, other: &Self) {
        self.cpus += other.cpus;
        self.memory += other.memory;
        self.received += other.received;
        self.sent += other.sent;
        self.read += other.read;
        self.written += other.written;
    }
}

/// One look.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    /// By container ID. One that just started comes with the next look.
    pub loads: BTreeMap<String, Load>,
    /// What the VM has: processors, and bytes of memory.
    pub processors: u64,
    pub memory: u64,
    /// What the VM costs this computer, the containers and all else in it.
    pub vm: Option<Taken>,
    /// The Linux machines, by name.
    pub machines: BTreeMap<String, Taken>,
    /// Docker's engine, with what runs builds.
    pub engine: Option<Taken>,
    /// What the VM's memory goes to.
    pub inside: Option<Inside>,
    /// The first since it was looked away: what came before it is not just before it.
    pub begins: bool,
    /// The engine counts what containers read and write. Of another computer that is known
    /// once one of them did.
    pub has_disk: bool,
}

/// What a part of it used between two looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Taken {
    /// 1.0 is one processor, all of it.
    pub cpus: f64,
    /// Bytes.
    pub memory: u64,
}

impl Taken {
    /// `None` when it began again in between. Each look has its moment.
    fn between(before: (Instant, Cost), now: (Instant, Cost)) -> Option<Self> {
        let elapsed = now.0.duration_since(before.0).as_nanos();
        let cpu = now.1.cpu.checked_sub(before.1.cpu)?;
        (elapsed > 0).then_some(Self {
            cpus: cpu as f64 / elapsed as f64,
            memory: now.1.memory,
        })
    }
}

/// What the memory the VM takes goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Containers,
    Machines,
    Engine,
    Kubernetes,
    Linux,
    Copies,
    Spare,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Self::Containers => "Containers",
            Self::Machines => "Machines",
            Self::Engine => "Docker",
            Self::Kubernetes => "Kubernetes",
            Self::Linux => "Linux",
            Self::Copies => "Copies of files",
            Self::Spare => "Not in use",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Containers | Self::Machines => "What they hold while they run",
            Self::Engine => "The engine, and builds that run",
            Self::Kubernetes => "What runs the cluster, without its pods",
            Self::Linux => "The system itself",
            Self::Copies => "Dropped when memory is short",
            Self::Spare => "Used before, kept until the VM stops",
        }
    }
}

/// Whether what containers read and write on the disk is counted. On Linux the user's
/// systemd has to be let count it, which it is not by itself.
pub fn counts_the_disk() -> bool {
    #[cfg(target_os = "linux")]
    {
        let user = rustix::process::getuid().as_raw();
        let theirs = format!(
            "/sys/fs/cgroup/user.slice/user-{user}.slice/user@{user}.service/cgroup.controllers"
        );
        std::fs::read_to_string(theirs)
            .is_ok_and(|controllers| controllers.split_whitespace().any(|one| one == "io"))
    }
    #[cfg(not(target_os = "linux"))]
    true
}

impl Sample {
    /// What the containers use together.
    pub fn total(&self) -> Load {
        let mut total = Load::default();
        for load in self.loads.values() {
            total.add(load);
        }
        // Of the same moment as the other parts.
        if let Some(inside) = &self.inside {
            total.memory = inside.containers.memory;
        }
        total
    }

    /// What the memory goes to, for as much of it as is known.
    pub fn parts(&self) -> Vec<(Part, u64)> {
        let vm = self.vm.map(|vm| vm.memory);
        self.inside
            .as_ref()
            .map_or_else(Vec::new, |inside| parts(inside, vm))
    }
}

/// A pod that runs, with what its containers use together.
pub struct PodLoad {
    pub id: String,
    pub name: String,
    /// `None` until one of them was looked at twice.
    pub load: Option<Load>,
}

/// The pods of this computer's cluster. Their containers are of no use one by one: one of
/// them has the network of all.
pub fn pods(snapshot: &Snapshot, loads: &BTreeMap<String, Load>) -> Vec<PodLoad> {
    let mut pods: BTreeMap<&str, PodLoad> = BTreeMap::new();
    let up = snapshot.containers.iter();
    for container in up.filter(|one| one.state.is_up()) {
        let Some(pod) = snapshot.pod_of(container) else {
            continue;
        };
        let all = pods.entry(pod.id).or_insert_with(|| PodLoad {
            id: pod.id.to_owned(),
            name: pod.name.to_owned(),
            load: None,
        });
        if let Some(load) = loads.get(&container.id) {
            all.load.get_or_insert_default().add(load);
        }
    }
    pods.into_values().collect()
}

/// What the VM's memory goes to. With the bytes that the VM takes of the host,
/// the parts add up to them.
pub fn parts(inside: &Inside, vm: Option<u64>) -> Vec<(Part, u64)> {
    let machines = inside.machines.values().map(|cost| cost.memory).sum();
    let spare = vm.map_or(0, |vm| vm.saturating_sub(inside.used()));
    let mut parts = vec![
        (Part::Containers, inside.containers.memory),
        (Part::Machines, machines),
        (Part::Engine, inside.engine.memory),
        (Part::Kubernetes, inside.kubernetes.memory),
        (Part::Linux, inside.linux()),
        (Part::Copies, inside.cache),
        (Part::Spare, spare),
    ];
    parts.retain(|(_, bytes)| *bytes > 0);
    parts
}

/// What Docker counts since a container started.
#[derive(Clone, Copy, Debug)]
struct Counters {
    at: Time,
    /// Nanoseconds of processor time.
    cpu: u64,
    memory: u64,
    received: u64,
    sent: u64,
    read: u64,
    written: u64,
    has_disk: bool,
}

impl Counters {
    /// `None` for a container that does not run.
    fn read(value: &Value) -> Option<Self> {
        let sum = |values: &mut dyn Iterator<Item = &Value>| -> u64 {
            values.filter_map(Value::as_u64).sum()
        };
        let networks = |what: &str| {
            let networks = value["networks"].as_object().into_iter().flatten();
            sum(&mut networks.map(|(_, network)| &network[what]))
        };
        let disk = |what: &str| {
            let entries = array(&value["blkio_stats"]["io_service_bytes_recursive"]).iter();
            let entries = entries.filter(|entry| {
                entry["op"]
                    .as_str()
                    .is_some_and(|op| op.eq_ignore_ascii_case(what))
            });
            sum(&mut entries.map(|entry| &entry["value"]))
        };
        Some(Self {
            at: Time::parse(value["read"].as_str()?)?,
            cpu: value["cpu_stats"]["cpu_usage"]["total_usage"].as_u64()?,
            memory: memory_held(&value["memory_stats"])?,
            received: networks("rx_bytes"),
            sent: networks("tx_bytes"),
            read: disk("read"),
            written: disk("write"),
            has_disk: !array(&value["blkio_stats"]["io_service_bytes_recursive"]).is_empty(),
        })
    }

    /// `None` when the counting began again in between, with a restart.
    fn since(&self, before: &Self) -> Option<Load> {
        let nanos = |time: Time| i128::from(time.secs) * 1_000_000_000 + i128::from(time.nanos);
        let elapsed = nanos(self.at) - nanos(before.at);
        if elapsed <= 0 {
            return None;
        }
        let seconds = elapsed as f64 / 1e9;
        let rate = |now: u64, before: u64| Some(now.checked_sub(before)? as f64 / seconds);
        Some(Load {
            cpus: rate(self.cpu, before.cpu)? / 1e9,
            memory: self.memory,
            received: rate(self.received, before.received)?,
            sent: rate(self.sent, before.sent)?,
            read: rate(self.read, before.read)?,
            written: rate(self.written, before.written)?,
        })
    }
}

/// Looks at one engine, again and again.
pub(crate) struct Looker {
    engine: Engine,
    /// The daemon's socket, which knows of the VM.
    control: PathBuf,
    processors: u64,
    memory: u64,
    before: BTreeMap<String, Counters>,
    costs_before: Option<(Instant, Costs)>,
    at_once: usize,
    has_disk: bool,
}

impl Looker {
    /// `is_far` for the engine of another computer.
    pub fn connect(engine: Engine, control: PathBuf, is_far: bool) -> io::Result<Self> {
        let info = engine.get_within("/info", &[], TIMEOUT)?;
        Ok(Self {
            engine,
            control,
            processors: info["NCPU"].as_u64().unwrap_or(1),
            memory: info["MemTotal"].as_u64().unwrap_or(0),
            before: BTreeMap::new(),
            costs_before: None,
            at_once: if is_far { AT_ONCE } else { 1 },
            has_disk: !is_far && counts_the_disk(),
        })
    }

    /// What these containers used since the last look.
    pub fn look(&mut self, containers: &[String], stop: &Stop) -> io::Result<Sample> {
        let mut sample = Sample {
            loads: BTreeMap::new(),
            processors: self.processors,
            memory: self.memory,
            ..self.look_at_vm().unwrap_or_default()
        };
        let counters = self.count(containers, stop)?;
        for (id, now) in &counters {
            let before = self.before.get(id);
            if let Some(load) = before.and_then(|before| now.since(before)) {
                sample.loads.insert(id.clone(), load);
            }
            self.has_disk |= now.has_disk;
        }
        sample.has_disk = self.has_disk;
        self.before = counters;
        Ok(sample)
    }

    /// What Docker counted of each, as many at once as it may be.
    fn count(&self, containers: &[String], stop: &Stop) -> io::Result<BTreeMap<String, Counters>> {
        let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
        let ask = || -> io::Result<Vec<(String, Counters)>> {
            let mut counted = Vec::new();
            while let Some(id) = containers.get(next.fetch_add(1, Ordering::Relaxed)) {
                // Nobody wants the rest.
                if failed.load(Ordering::Relaxed) || stop.wait(Duration::ZERO) {
                    break;
                }
                match self.ask(id) {
                    Ok(counters) => counted.extend(counters.map(|now| (id.clone(), now))),
                    Err(error) => {
                        failed.store(true, Ordering::Relaxed);
                        return Err(error);
                    }
                }
            }
            Ok(counted)
        };
        thread::scope(|scope| {
            let others = 1..self.at_once.min(containers.len());
            let others: Vec<_> = others.map(|_| scope.spawn(ask)).collect();
            let mut all: BTreeMap<_, _> = ask()?.into_iter().collect();
            for other in others {
                all.extend(other.join().expect("only asks Docker")?);
            }
            Ok(all)
        })
    }

    /// `None` for one that does not run, or is gone since the list was read.
    fn ask(&self, id: &str) -> io::Result<Option<Counters>> {
        let path = format!("/containers/{id}/stats");
        let query = [("stream", "0"), ("one-shot", "1")];
        match self.engine.get_within(&path, &query, TIMEOUT) {
            Ok(value) => Ok(Counters::read(&value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// What the daemon knows. Without it, the containers' numbers still show.
    fn look_at_vm(&mut self) -> Option<Sample> {
        let mut client = Client::connect(&self.control).ok()??;
        let ServerMessage::Costs(costs) = client.ask(&ClientMessage::Costs).ok()? else {
            return None;
        };
        let now = Instant::now();
        let before = self.costs_before.replace((now, costs.clone()));
        Some(before.map_or_else(Sample::default, |(then, before)| {
            Self::compare((then, &before), (now, costs))
        }))
    }

    fn compare((then, before): (Instant, &Costs), (now, costs): (Instant, Costs)) -> Sample {
        let taken = |before: Option<Cost>, cost: Option<Cost>| {
            Taken::between((then, before?), (now, cost?))
        };
        let of_vm = |costs: &Costs| {
            costs.vm.map(|vm| Cost {
                memory: vm.memory,
                cpu: vm.cpu,
            })
        };
        let mut sample = Sample {
            vm: taken(of_vm(before), of_vm(&costs)),
            ..Sample::default()
        };
        if let Some(inside) = costs.inside {
            let before = before.inside.as_ref();
            sample.engine = taken(before.map(|before| before.engine), Some(inside.engine));
            for (name, cost) in &inside.machines {
                let before = before.and_then(|before| before.machines.get(name));
                if let Some(taken) = taken(before.copied(), Some(*cost)) {
                    sample.machines.insert(name.clone(), taken);
                }
            }
            sample.inside = Some(inside);
        }
        sample
    }
}

/// Goes on looking until it is dropped.
pub struct Looking(pub(crate) Arc<Stop>);

#[derive(Default)]
pub(crate) struct Stop {
    stopped: Mutex<bool>,
    told: Condvar,
}

impl Stop {
    /// Waits, and says whether to stop.
    pub fn wait(&self, time: Duration) -> bool {
        let stopped = self.stopped.lock().expect("never poisoned");
        let (stopped, _) = self
            .told
            .wait_timeout_while(stopped, time, |stopped| !*stopped)
            .expect("never poisoned");
        *stopped
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        *self.0.stopped.lock().expect("never poisoned") = true;
        self.0.told.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn counters(second: u32, cpu: u64, received: u64, written: u64) -> Counters {
        Counters::read(&json!({
            "read": format!("2026-12-21T10:00:{second:02}.5Z"),
            "cpu_stats": { "cpu_usage": { "total_usage": cpu } },
            "memory_stats": { "usage": 700, "stats": { "file": 200 } },
            "networks": {
                "eth0": { "rx_bytes": received, "tx_bytes": 10 },
                "eth1": { "rx_bytes": 5, "tx_bytes": 20 },
            },
            "blkio_stats": { "io_service_bytes_recursive": [
                { "major": 254, "minor": 0, "op": "read", "value": 4096 },
                { "major": 254, "minor": 0, "op": "write", "value": written },
                { "major": 253, "minor": 0, "op": "Write", "value": 1 },
            ] },
        }))
        .unwrap()
    }

    #[test]
    fn rates_between_two_looks() {
        let (first, second) = (
            counters(1, 0, 100, 0),
            counters(3, 3_000_000_000, 1100, 500),
        );
        assert_eq!((first.sent, first.received, first.written), (30, 105, 1));
        let load = second.since(&first).unwrap();
        assert_eq!(
            load,
            Load {
                cpus: 1.5,
                memory: 500,
                received: 500.,
                sent: 0.,
                read: 0.,
                written: 250.,
            }
        );
        // It restarted, or Docker answered from the same moment.
        assert_eq!(first.since(&second), None);
        assert_eq!(first.since(&first), None);
    }

    #[test]
    fn what_the_vm_used_between_two_looks() {
        let begin = Instant::now();
        let at = |seconds, cpu| {
            let usage = Cost { memory: 9, cpu };
            (begin + Duration::from_secs(seconds), usage)
        };
        let load = Taken::between(at(0, 5), at(2, 3_000_000_005)).unwrap();
        assert_eq!((load.cpus, load.memory), (1.5, 9));
        // Another VM, which counts from the start.
        assert_eq!(Taken::between(at(0, 5), at(2, 1)), None);
        assert_eq!(Taken::between(at(1, 5), at(1, 5)), None);
    }

    #[test]
    fn what_does_not_run_or_does_not_count() {
        let stopped = json!({ "read": "0001-01-01T00:00:00Z", "cpu_stats": {} });
        assert!(Counters::read(&stopped).is_none());
        // Without a network, and before the first byte from the disk.
        let bare = Counters::read(&json!({
            "read": "2026-12-21T10:00:01Z",
            "cpu_stats": { "cpu_usage": { "total_usage": 1 } },
            "memory_stats": { "usage": 700 },
            "blkio_stats": { "io_service_bytes_recursive": null },
        }))
        .unwrap();
        assert_eq!((bare.received, bare.read, bare.memory), (0, 0, 700));
    }

    #[test]
    fn what_the_memory_goes_to() {
        let cost = |memory, cpu| Cost { memory, cpu };
        let costs = |cpu, footprint| Costs {
            vm: Some(hidecore_core::model::VmUsage {
                memory: footprint,
                cpu,
            }),
            inside: Some(Inside {
                total: 1000,
                free: 600,
                cache: 100,
                containers: cost(0, 0),
                engine: cost(120, cpu),
                kubernetes: cost(40, 0),
                machines: [("dev".to_owned(), cost(80, cpu / 2))].into(),
            }),
        };
        let then = Instant::now();
        let now = then + Duration::from_secs(2);
        let sample = Looker::compare((then, &costs(0, 700)), (now, costs(2_000_000_000, 700)));
        let taken = |cpus, memory| Taken { cpus, memory };
        assert_eq!(sample.vm, Some(taken(1., 700)));
        assert_eq!(sample.engine, Some(taken(1., 120)));
        assert_eq!(sample.machines["dev"], taken(0.5, 80));
        let parts = sample.parts();
        let expected = [
            (Part::Machines, 80),
            (Part::Engine, 120),
            (Part::Kubernetes, 40),
            (Part::Linux, 60),
            (Part::Copies, 100),
            (Part::Spare, 300),
        ];
        assert_eq!(parts, expected);
        assert_eq!(parts.iter().map(|(_, bytes)| bytes).sum::<u64>(), 700);
        // A machine that just started has no look before this one.
        let mut before = costs(0, 700);
        before.inside.as_mut().unwrap().machines.clear();
        let sample = Looker::compare((then, &before), (now, costs(2, 700)));
        assert!(sample.machines.is_empty());
        // Without the agent's answer nothing is said of it.
        assert!(Sample::default().parts().is_empty());
    }

    /// An engine with containers that only have a name, which takes a moment for each. It
    /// knows how many were asked for at once, and how many in all.
    #[cfg(unix)]
    struct Slow {
        _folder: tempfile::TempDir,
        looker: Looker,
        most: Arc<AtomicUsize>,
        asked: Arc<AtomicUsize>,
    }

    #[cfg(unix)]
    impl Slow {
        fn start(is_far: bool, disk: &'static str) -> Self {
            use std::io::{BufRead, BufReader, Write};

            let folder = tempfile::tempdir().unwrap();
            let socket = folder.path().join("docker.sock");
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            let (now, most, asked) =
                <(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>)>::default();
            let counts = (most.clone(), asked.clone());
            thread::spawn(move || {
                for client in listener.incoming() {
                    let (now, (most, asked)) = (now.clone(), counts.clone());
                    thread::spawn(move || {
                        let mut client = client.unwrap();
                        let mut lines = BufReader::new(client.try_clone().unwrap()).lines();
                        let request = lines.next().unwrap().unwrap();
                        while !lines.next().unwrap().unwrap().is_empty() {}
                        let mut status = "200 OK";
                        let answer = if request.contains("/version") {
                            r#"{"ApiVersion":"1.51"}"#.to_owned()
                        } else if request.contains("/info") {
                            r#"{"NCPU":4,"MemTotal":1000}"#.to_owned()
                        } else {
                            let count = asked.fetch_add(1, Ordering::SeqCst);
                            most.fetch_max(
                                now.fetch_add(1, Ordering::SeqCst) + 1,
                                Ordering::SeqCst,
                            );
                            thread::sleep(Duration::from_millis(20));
                            now.fetch_sub(1, Ordering::SeqCst);
                            if request.contains("/gone/") {
                                status = "404 Not Found";
                            } else if request.contains("/broken/") {
                                status = "500 Internal Server Error";
                            }
                            format!(
                                r#"{{"read":"2026-12-21T10:00:{:02}Z","cpu_stats":{{"cpu_usage":{{"total_usage":1}}}},"memory_stats":{{"usage":7}},"blkio_stats":{{"io_service_bytes_recursive":{disk}}}}}"#,
                                count % 60
                            )
                        };
                        let _ = write!(client, "HTTP/1.1 {status}\r\n\r\n{answer}");
                    });
                }
            });
            let engine = Engine::connect(&socket).unwrap();
            let looker = Looker::connect(engine, folder.path().join("none"), is_far).unwrap();
            Self {
                _folder: folder,
                looker,
                most,
                asked,
            }
        }

        fn look(&mut self, containers: &[&str], stop: &Stop) -> io::Result<Sample> {
            let containers: Vec<_> = containers.iter().map(|one| (*one).to_owned()).collect();
            self.looker.look(&containers, stop)
        }
    }

    #[cfg(unix)]
    #[test]
    fn several_of_another_computer_are_asked_for_at_once() {
        let names: Vec<_> = (0..20).map(|number| number.to_string()).collect();
        let mut names: Vec<_> = names.iter().map(String::as_str).collect();
        names.push("gone");
        let mut far = Slow::start(true, r#"[{"op":"read","value":1}]"#);
        let first = far.look(&names, &Stop::default()).unwrap();
        assert!(first.loads.is_empty());
        // Whether it counts the disk was not known before, wherever that is asked.
        assert!(first.has_disk && first.vm.is_none());
        let most = far.most.load(Ordering::SeqCst);
        assert!((2..=AT_ONCE).contains(&most), "{most} at once");
        assert_eq!(far.asked.load(Ordering::SeqCst), 21);
        assert_eq!(far.looker.before.len(), 20);

        let mut here = Slow::start(false, "null");
        here.look(&names, &Stop::default()).unwrap();
        assert_eq!(here.most.load(Ordering::SeqCst), 1);
        assert!(
            !Slow::start(true, "null")
                .look(&names, &Stop::default())
                .unwrap()
                .has_disk
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_look_that_fails_or_that_nobody_wants_asks_for_no_more() {
        let mut names = vec!["broken"];
        names.extend(["one"; 100]);
        let mut far = Slow::start(true, "null");
        assert!(far.look(&names, &Stop::default()).is_err());
        assert!(far.asked.load(Ordering::SeqCst) <= 2 * AT_ONCE);
        let mut far = Slow::start(true, "null");
        let stop = Stop::default();
        *stop.stopped.lock().unwrap() = true;
        far.look(&names, &stop).unwrap();
        assert_eq!(far.asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_total_of_all() {
        let load = Load {
            cpus: 0.5,
            memory: 10,
            ..Load::default()
        };
        let sample = Sample {
            loads: [("a".to_owned(), load), ("b".to_owned(), load)].into(),
            ..Sample::default()
        };
        assert_eq!((sample.total().cpus, sample.total().memory), (1., 20));
    }
}
