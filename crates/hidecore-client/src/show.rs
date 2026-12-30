//! How clients say things: sizes, ages, states and ports in words, and the
//! order and filter of a list. Kept here, away from any window, to be tested
//! and to read the same everywhere.

use std::cmp::Ordering;
use std::fmt;

use hidecore_core::computer::{self, Computer};
use hidecore_core::domains::{self, Place, Route, Site};
use hidecore_core::guest::Protocol;
use hidecore_core::kubernetes::State;
use hidecore_core::machine::{DISTROS, Machine, Port as MachinePort, Rest};
use hidecore_core::model::{Certificates, EngineState, Https, Lost, LostPort};
use hidecore_core::volumes::VolumeSnapshot;
use jiff::{Timestamp, ZonedDateTime};

pub use crate::answer::marked;
use crate::builds::{Build, BuildState};
use crate::files::{Entry, FileKind};
use crate::live::Snapshot;
use crate::model::{Container, ContainerState, Health, Image, Network, Port, Project, Volume};
use crate::time::Time;
use crate::usb;

/// Bytes, as Docker writes them.
pub struct Size(pub u64);

/// What the engine runs in, after "the": only on macOS there is a VM of ours (ADR 0028,
/// ADR 0033).
pub const HOST: &str = if cfg!(target_os = "macos") {
    "Linux VM"
} else {
    "engine"
};

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
        if self.0 < 1000 {
            return write!(f, "{} B", self.0);
        }
        let mut size = self.0 as f64 / 1000.0;
        let mut unit = 0;
        while size >= 999.5 && unit + 1 < UNITS.len() {
            size /= 1000.0;
            unit += 1;
        }
        let decimals = usize::from(size < 99.95);
        write!(f, "{size:.decimals$} {}", UNITS[unit])
    }
}

/// Processor time as Docker writes it: 100% is one processor, all of it.
pub fn percent(cpus: f64) -> String {
    format!("{:.1}%", cpus * 100.)
}

/// Bytes a second. Empty for none, so that what moves stands out.
pub fn rate(bytes: f64) -> String {
    if bytes < 1. {
        String::new()
    } else {
        format!("{}/s", Size(bytes as u64))
    }
}

/// How long something took: `2.8 s`, `34 s`, `1 min 5 s`, `2 h 5 min`.
pub fn took(seconds: f64) -> String {
    if seconds < 9.95 {
        return format!("{seconds:.1} s");
    }
    took_whole(seconds.round() as u64)
}

/// As [`took`], for what is counted in whole seconds.
pub fn took_whole(seconds: u64) -> String {
    match seconds {
        whole @ ..60 => format!("{whole} s"),
        whole @ 60..3600 => format!("{} min {} s", whole / 60, whole % 60),
        whole => format!("{} h {} min", whole / 3600, whole % 3600 / 60),
    }
}

/// How long ago something was, in its largest unit: `3 minutes ago`.
pub fn ago(then: i64, now: i64) -> String {
    const UNITS: [(i64, &str); 6] = [
        (365 * 86_400, "year"),
        (30 * 86_400, "month"),
        (7 * 86_400, "week"),
        (86_400, "day"),
        (3600, "hour"),
        (60, "minute"),
    ];
    let seconds = now - then;
    match UNITS.iter().find(|(length, _)| seconds >= *length) {
        Some((length, unit)) => {
            let number = seconds / length;
            let plural = if number == 1 { "" } else { "s" };
            format!("{number} {unit}{plural} ago")
        }
        None => "just now".to_owned(),
    }
}

/// When something was, on this computer's clock: `14:05 on 23 December`, with the year if it
/// is not this one's.
pub fn moment(then: u64) -> String {
    moment_at(then, &ZonedDateTime::now())
}

/// What going back to a snapshot of a machine loses.
pub fn lost_since(machine: &str, then: u64) -> String {
    format!(
        "Everything that changed in {machine} since {} is gone: files, packages, databases. Your \
         folders on this computer stay as they are.",
        moment(then)
    )
}

fn moment_at(then: u64, now: &ZonedDateTime) -> String {
    let then = i64::try_from(then)
        .ok()
        .and_then(|then| Timestamp::from_second(then).ok());
    let then = then
        .unwrap_or_default()
        .to_zoned_datetime(now.time_zone().clone());
    let year = if then.year() == now.year() { "" } else { " %Y" };
    then.strftime(&format!("%H:%M on %-d %B{year}")).to_string()
}

/// How good a state is, for its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Good,
    /// Neither: stopped on purpose, for example.
    Quiet,
    /// On hold, or only in part as it should be.
    Waiting,
    /// On its way somewhere: something happens now.
    Going,
    Bad,
}

/// A container's state in a word or two, and its mood.
pub fn state(container: &Container) -> (String, Mood) {
    let text = |text: &str, mood| (text.to_owned(), mood);
    match (container.state, container.health) {
        (ContainerState::Running, None) => text("Running", Mood::Good),
        (ContainerState::Running, Some(Health::Healthy)) => text("Healthy", Mood::Good),
        (ContainerState::Running, Some(Health::Starting)) => text("Starting", Mood::Going),
        (ContainerState::Running, Some(Health::Unhealthy)) => text("Unhealthy", Mood::Bad),
        (ContainerState::Paused, _) => text("Paused", Mood::Waiting),
        (ContainerState::Restarting, _) => text("Restarting", Mood::Going),
        (ContainerState::Created, _) => text("Created", Mood::Quiet),
        (ContainerState::Dead, _) => text("Dead", Mood::Bad),
        (ContainerState::Exited, _) => match container.exit_code {
            // 137 and 143: killed or asked to end, as `docker stop` does.
            None | Some(0 | 137 | 143) => text("Stopped", Mood::Quiet),
            Some(code) => (format!("Failed ({code})"), Mood::Bad),
        },
    }
}

/// An image's name without its registry, which says little and comes first.
pub fn image(name: &str) -> &str {
    match name.split_once('/') {
        Some((registry, rest)) if registry.contains(['.', ':']) || registry == "localhost" => rest,
        _ => name
            .get(..19)
            .filter(|_| name.starts_with("sha256:"))
            .unwrap_or(name),
    }
}

/// A port and where it is reached: `8080 → 80`, or `53/udp` when it is not
/// published.
pub fn port(port: &Port) -> String {
    let protocol = match port.protocol.as_str() {
        "tcp" => String::new(),
        other => format!("/{other}"),
    };
    match port.host {
        Some(host) => format!("{host} → {}{protocol}", port.container),
        None => format!("{}{protocol}", port.container),
    }
}

/// What became of a published port, if it could not be opened here.
pub fn lost<'a>(port: &Port, lost: &'a [LostPort]) -> Option<&'a LostPort> {
    let protocol = |one: &LostPort| match one.protocol {
        Protocol::Tcp => "tcp",
        Protocol::Udp => "udp",
    };
    lost.iter()
        .find(|one| Some(one.port) == port.host && protocol(one) == port.protocol)
}

/// Why, and what can be done, in a sentence.
pub fn why_lost(lost: &LostPort) -> String {
    let port = match lost.protocol {
        Protocol::Tcp => lost.port.to_string(),
        Protocol::Udp => format!("{}/udp", lost.port),
    };
    match &lost.why {
        Lost::Taken => format!(
            "Port {port} is taken by another program on this computer. It opens here as soon as \
             that one lets it go."
        ),
        Lost::Kept => format!(
            "This computer keeps port {port} from its users. To allow it: sudo sysctl \
             net.ipv4.ip_unprivileged_port_start={}",
            lost.port
        ),
        Lost::Other { error } => format!("Port {port} could not be opened: {error}."),
    }
}

/// Whose certificates the engine trusts besides its own, and which registries have
/// their own, in a sentence each. `None` for nobody's.
pub fn trusted(certificates: &Certificates) -> Option<String> {
    /// A company has one or two.
    const SHOWN: usize = 5;
    let said = |what: &str, names: &[String]| {
        let more = match names.len().saturating_sub(SHOWN) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let names = names[..names.len().min(SHOWN)].join(", ");
        (!names.is_empty()).then(|| format!("{what}: {names}{more}."))
    };
    let sentences: Vec<_> = [
        said(
            "The engine trusts what was added to this computer",
            &certificates.names,
        ),
        said(
            "The engine has certificates for single registries",
            &certificates.registries,
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

/// The published ports, the ones a list has room for: `8080 → 80`, or `80 → 80
/// (taken)`.
pub fn published(container: &Container, lost_ports: &[LostPort]) -> String {
    let ports: Vec<_> = container
        .ports
        .iter()
        .filter(|port| port.host.is_some())
        .map(|one| match lost(one, lost_ports).map(|lost| &lost.why) {
            None => port(one),
            Some(Lost::Taken) => format!("{} (taken)", port(one)),
            Some(_) => format!("{} (closed)", port(one)),
        })
        .collect();
    ports.join(", ")
}

/// What stops with the VM: `web, db and a build`. `None` when nothing runs.
pub fn what_stops(snapshot: &Snapshot) -> Option<String> {
    const NAMED: usize = 6;
    let up = snapshot.own().filter(|one| one.state.is_up());
    let mut stops: Vec<_> = up.map(|container| container.name.clone()).collect();
    stops.sort_by(|one, other| natural(one, other));
    if stops.len() > NAMED {
        let more = stops.split_off(NAMED - 1).len();
        stops.push(format!("{more} more containers"));
    }
    match pods_up(snapshot) {
        0 => {}
        1 => stops.push("a pod".to_owned()),
        count => stops.push(format!("{count} pods")),
    }
    let machines = snapshot.machines.iter().filter(|machine| machine.running);
    stops.extend(machines.map(|machine| format!("the machine {}", machine.name)));
    let builds = snapshot.builds.iter();
    match builds
        .filter(|build| build.state == BuildState::Running)
        .count()
    {
        0 => {}
        1 => stops.push("a build".to_owned()),
        count => stops.push(format!("{count} builds")),
    }
    // Something may be half written to it.
    let open = snapshot
        .usb
        .devices
        .iter()
        .filter(|device| device.is_open());
    stops.extend(open.map(|device| format!("what uses {}", usb::name(device))));
    let last = stops.pop()?;
    Some(match stops.len() {
        0 => last,
        _ => format!("{} and {last}", stops.join(", ")),
    })
}

/// How many pods of the user's run.
pub fn pods_up(snapshot: &Snapshot) -> usize {
    let is_up = snapshot.engine.is_some_and(EngineState::is_up);
    if !is_up || snapshot.kubernetes.cluster.state != State::On {
        return 0;
    }
    snapshot.kubernetes.cluster.pods as usize
}

/// The names of what runs, for the addresses.
pub(crate) fn sites(snapshot: &Snapshot) -> Vec<Site> {
    let up = snapshot.own().filter(|one| one.state.is_up());
    let machines = snapshot.machines.iter().map(Site::from);
    let services = domains::services_of(&snapshot.cluster.services);
    up.map(Container::site)
        .chain(machines)
        .chain(services)
        .collect()
}

/// Where a browser finds a container's pages, published or not. `None` for one
/// that has none, or does not run.
pub fn address(container: &Container, snapshot: &Snapshot) -> Option<String> {
    let name = domains::name_of(&sites(snapshot), &Place::Container(container.id.clone()))?;
    Some(domains::address(&name, snapshot.domains?))
}

/// Where a browser finds what is on a published port. `None` for one that is not open
/// here, or speaks no TCP.
pub fn port_address(port: &Port, lost_ports: &[LostPort]) -> Option<String> {
    let host = port.host.filter(|_| port.protocol == "tcp")?;
    if lost(port, lost_ports).is_some() {
        return None;
    }
    Some(page_at(host, port.container))
}

/// What a browser opens at a port of this computer, which leads to `inside`.
pub fn page_at(here: u16, inside: u16) -> String {
    let scheme = if matches!(inside, 443 | 8443) {
        "https"
    } else {
        "http"
    };
    format!("{scheme}://localhost:{here}")
}

/// All that a browser can open of a container: by its name, and on its ports.
pub fn pages(container: &Container, snapshot: &Snapshot) -> Vec<String> {
    let ports = container.ports.iter();
    let ports = ports.filter_map(|port| port_address(port, &snapshot.lost_ports));
    pages_of(address(container, snapshot), ports, snapshot)
}

/// The page at a name, the same over HTTPS and those at ports, each once.
pub(crate) fn pages_of(
    named: Option<String>,
    ports: impl Iterator<Item = String>,
    snapshot: &Snapshot,
) -> Vec<String> {
    let secure = named.as_ref().and_then(|url| over_https(url, snapshot));
    let mut pages: Vec<_> = named.into_iter().chain(secure).chain(ports).collect();
    let mut seen = std::collections::BTreeSet::new();
    pages.retain(|url| seen.insert(url.clone()));
    pages
}

/// The same for a project.
pub fn project_address(project: &str, snapshot: &Snapshot) -> Option<String> {
    let name = domains::project_name(&sites(snapshot), project)?;
    Some(domains::address(&name, snapshot.domains?))
}

/// The same address over HTTPS, where that is on (ADR 0027).
pub fn over_https(address: &str, snapshot: &Snapshot) -> Option<String> {
    let Some(Https::On { port }) = snapshot.https else {
        return None;
    };
    let name = domains::name_in(address.strip_prefix("http://")?)?;
    Some(domains::secure_address(&name, port))
}

/// A column to order containers by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerColumn {
    Name,
    Image,
    State,
    Ports,
    Created,
}

/// The containers `filter` finds, in the order of `column`.
pub fn containers(
    all: &[Container],
    filter: &str,
    column: ContainerColumn,
    descending: bool,
) -> Vec<Container> {
    let mut shown: Vec<_> = all
        .iter()
        .filter(|one| finds(filter, &searched(one)))
        .cloned()
        .collect();
    let host = |one: &Container| one.ports.iter().filter_map(|port| port.host).min();
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            ContainerColumn::Name => Ordering::Equal,
            ContainerColumn::Image => natural(&one.image, &other.image),
            ContainerColumn::State => one.state.cmp(&other.state),
            // Those without a published port last.
            ContainerColumn::Ports => {
                (host(one).is_none(), host(one)).cmp(&(host(other).is_none(), host(other)))
            }
            // The newest first.
            ContainerColumn::Created => other.created.cmp(&one.created),
        },
        |one, other| natural(&one.name, &other.name),
    );
    shown
}

/// What a search looks into.
fn searched(container: &Container) -> [String; 5] {
    [
        container.name.clone(),
        container.image.clone(),
        container.project().unwrap_or_default().to_owned(),
        published(container, &[]),
        state(container).0,
    ]
}

/// `Ubuntu 26.04`, or `Arch Linux`, which has no releases.
pub fn system(machine: &Machine) -> String {
    let distro = DISTROS.iter().find(|distro| distro.id == machine.distro);
    let title = distro.map_or(&*machine.distro, |distro| distro.title_here());
    match &*machine.release {
        "latest" => title.to_owned(),
        release => format!("{title} {release}"),
    }
}

/// A machine's state in a word, and its mood.
pub fn machine_state(machine: &Machine) -> (&'static str, Mood) {
    match machine.rest {
        _ if machine.running => ("Running", Mood::Good),
        Rest::Asleep => ("Asleep", Mood::Quiet),
        Rest::Off | Rest::WithTheVm => ("Off", Mood::Quiet),
    }
}

/// A port a machine listens on: `3000`, `1194/udp`, or `5432 (taken)`.
pub fn machine_port(port: &MachinePort) -> String {
    let protocol = match port.protocol {
        Protocol::Tcp => "",
        Protocol::Udp => "/udp",
    };
    let taken = if port.taken { " (taken)" } else { "" };
    format!("{}{protocol}{taken}", port.port)
}

/// What reaches a machine through the user's `ssh`.
pub fn ssh_command(name: &str) -> String {
    format!("ssh {}", hidecore_core::machine::ssh_host(name))
}

/// Where a browser finds a machine's pages. `None` for one that has none, does
/// not run, or whose name a container has.
pub fn machine_address(machine: &Machine, snapshot: &Snapshot) -> Option<String> {
    let place = Place::Machine(machine.name.clone());
    let name = domains::name_of(&sites(snapshot), &place)?;
    Some(domains::address(&name, snapshot.domains?))
}

/// Where a browser finds what a machine has on a port: here on the same number,
/// or by its name if something else has that.
pub fn machine_port_address(
    machine: &Machine,
    port: &MachinePort,
    snapshot: &Snapshot,
) -> Option<String> {
    if port.protocol == Protocol::Udp {
        return None;
    }
    if !port.taken {
        let scheme = if matches!(port.port, 443 | 8443) {
            "https"
        } else {
            "http"
        };
        return Some(format!("{scheme}://localhost:{}", port.port));
    }
    let name = format!("{}.{}", port.port, machine.name);
    let route = domains::route(&sites(snapshot), &name);
    let leads =
        matches!(route, Route::To { place: Place::Machine(found), .. } if found == machine.name);
    leads
        .then(|| domains::address(&name, snapshot.domains.unwrap_or(80)))
        .filter(|_| snapshot.domains.is_some())
}

/// Every page of a machine that a browser opens, its own name first.
pub fn machine_pages(machine: &Machine, snapshot: &Snapshot) -> Vec<String> {
    let ports = machine.ports.iter();
    let ports = ports.filter_map(|port| machine_port_address(machine, port, snapshot));
    pages_of(machine_address(machine, snapshot), ports, snapshot)
}

/// Those of a machine, one after the other.
pub fn machine_ports(machine: &Machine) -> String {
    let ports: Vec<_> = machine.ports.iter().map(machine_port).collect();
    ports.join(", ")
}

/// What keeps a machine from going to sleep, in a few words. Empty for one that
/// does not run or that nothing uses.
pub fn machine_use(machine: &Machine, sleep: bool) -> String {
    match machine.in_use(sleep) {
        Some(used) if machine.running => used.to_string(),
        _ => String::new(),
    }
}

/// A column to order machines by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineColumn {
    Name,
    State,
    System,
    Ports,
    Use,
}

/// One that is on the Machines page: Linux beside the containers, or a whole computer with
/// a screen (ADR 0042).
#[derive(Clone, Debug, PartialEq)]
pub enum AnyMachine {
    Linux(Machine),
    Whole(Computer),
}

impl AnyMachine {
    pub fn name(&self) -> &str {
        match self {
            Self::Linux(machine) => &machine.name,
            Self::Whole(computer) => &computer.name,
        }
    }

    pub fn state(&self) -> (&'static str, Mood) {
        match self {
            Self::Linux(machine) => machine_state(machine),
            Self::Whole(computer) => computer_state(computer),
        }
    }

    pub fn system(&self) -> String {
        match self {
            Self::Linux(machine) => system(machine),
            Self::Whole(computer) => computer_system(computer),
        }
    }

    pub fn ports(&self) -> String {
        match self {
            Self::Linux(machine) => machine_ports(machine),
            Self::Whole(_) => String::new(),
        }
    }

    /// `sleep` for machines that go to sleep when nothing uses them. A whole computer never
    /// does by itself.
    pub fn used(&self, sleep: bool) -> String {
        match self {
            Self::Linux(machine) => machine_use(machine, sleep),
            Self::Whole(computer) if computer.now.is_some_and(|now| now.shown) => {
                "its window".to_owned()
            }
            Self::Whole(_) => String::new(),
        }
    }
}

/// `hideOS Workstation`.
pub fn computer_system(computer: &Computer) -> String {
    computer::title(&computer.kept.system, &computer.kept.edition)
}

pub fn computer_state(computer: &Computer) -> (&'static str, Mood) {
    match computer.now {
        None if computer.error.is_some() => ("Failed", Mood::Bad),
        None => ("Off", Mood::Quiet),
        Some(now) if now.disk_full => ("Disk full", Mood::Bad),
        Some(now) if now.installing.is_some() => ("Installing", Mood::Going),
        Some(now) if !now.on => ("Starting", Mood::Going),
        Some(now) if now.leaving => ("Turning off", Mood::Going),
        Some(now) if now.stays_on => ("Still on", Mood::Waiting),
        Some(_) => ("Running", Mood::Good),
    }
}

/// The machines `filter` finds, in the order of `column`.
pub fn machines(
    snapshot: &Snapshot,
    filter: &str,
    column: MachineColumn,
    descending: bool,
) -> Vec<AnyMachine> {
    let searched = |one: &AnyMachine| {
        [
            one.name().to_owned(),
            one.system(),
            one.ports(),
            one.state().0.to_owned(),
        ]
    };
    let linux = snapshot.machines.iter().cloned().map(AnyMachine::Linux);
    let whole = snapshot.computers.iter().cloned().map(AnyMachine::Whole);
    let mut shown: Vec<_> = linux
        .chain(whole)
        .filter(|one| finds(filter, &searched(one)))
        .collect();
    let first = |one: &AnyMachine| match one {
        AnyMachine::Linux(machine) => machine.ports.first().map(|port| port.port),
        AnyMachine::Whole(_) => None,
    };
    // Those that run first, and then those that wake up by themselves.
    let rank = |one: &AnyMachine| match one {
        AnyMachine::Linux(machine) => (!machine.running, machine.rest != Rest::Asleep),
        AnyMachine::Whole(computer) => (computer.now.is_none(), true),
    };
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            MachineColumn::Name => Ordering::Equal,
            MachineColumn::State => rank(one).cmp(&rank(other)),
            MachineColumn::System => natural(&one.system(), &other.system()),
            MachineColumn::Ports => {
                (first(one).is_none(), first(one)).cmp(&(first(other).is_none(), first(other)))
            }
            MachineColumn::Use => {
                let used = |one: &AnyMachine| one.used(true);
                (used(one).is_empty(), used(one)).cmp(&(used(other).is_empty(), used(other)))
            }
        },
        |one, other| natural(one.name(), other.name()),
    );
    shown
}

/// A project's state in a few words, and its mood: the worst among its
/// services.
pub fn project_state(project: &Project) -> (String, Mood) {
    let services: Vec<_> = services(project).collect();
    let up = services.iter().filter(|one| one.state.is_up()).count();
    let moods: Vec<_> = services.iter().map(|one| state(one).1).collect();
    let text = match (up, services.len()) {
        (0, _) => "Stopped".to_owned(),
        (up, all) if up == all => "Running".to_owned(),
        (up, all) => format!("{up} of {all} running"),
    };
    let mood = if moods.contains(&Mood::Bad) {
        Mood::Bad
    } else if up == 0 {
        Mood::Quiet
    } else if moods.contains(&Mood::Going) {
        Mood::Going
    } else if up < services.len() || moods.contains(&Mood::Waiting) {
        Mood::Waiting
    } else {
        Mood::Good
    };
    (text, mood)
}

/// A project's containers but for those `docker compose run` made.
pub fn services(project: &Project) -> impl Iterator<Item = &Container> {
    project
        .containers
        .iter()
        .filter(|container| !container.is_one_off())
}

/// A column to order projects by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectColumn {
    Name,
    State,
    Services,
    Ports,
}

/// The published ports of a whole project.
pub fn project_ports(project: &Project, lost: &[LostPort]) -> String {
    let containers = project.containers.iter();
    let ports: Vec<_> = containers.map(|one| published(one, lost)).collect();
    let ports: Vec<_> = ports.iter().filter(|ports| !ports.is_empty()).collect();
    ports
        .iter()
        .map(|ports| ports.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The projects `filter` finds, by their name or what is in them.
pub fn projects(
    snapshot: &Snapshot,
    filter: &str,
    column: ProjectColumn,
    descending: bool,
) -> Vec<Project> {
    let mut shown = Project::all(&snapshot.containers);
    shown.retain(|project| {
        let mut texts = vec![project_state(project).0];
        texts.extend(project.containers.iter().flat_map(searched));
        finds(filter, &texts)
    });
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            ProjectColumn::Name => Ordering::Equal,
            // The most alive first.
            ProjectColumn::State => other.running().cmp(&one.running()),
            ProjectColumn::Services => one.containers.len().cmp(&other.containers.len()),
            ProjectColumn::Ports => {
                let (one, other) = (project_ports(one, &[]), project_ports(other, &[]));
                (one.is_empty(), one).cmp(&(other.is_empty(), other))
            }
        },
        |one, other| natural(&one.name, &other.name),
    );
    shown
}

/// Something containers use, and the names of those that do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Used<T> {
    pub item: T,
    pub by: Vec<String>,
}

impl<T> Used<T> {
    fn new(item: T, containers: &[Container], uses: impl Fn(&Container, &T) -> bool) -> Self {
        let by = containers
            .iter()
            .filter(|container| uses(container, &item))
            .map(|container| container.title().to_owned())
            .collect();
        Self { item, by }
    }

    /// `2 containers`, or nothing.
    pub fn count(&self) -> String {
        match self.by.len() {
            0 => String::new(),
            1 => "1 container".to_owned(),
            count => format!("{count} containers"),
        }
    }
}

/// A column to order images by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildColumn {
    Name,
    State,
    Took,
    Started,
}

pub fn build_state(build: &Build) -> (String, Mood) {
    let (text, mood) = match build.state {
        BuildState::Running => ("Building", Mood::Going),
        BuildState::Done => ("Done", Mood::Good),
        BuildState::Cancelled => ("Cancelled", Mood::Quiet),
        BuildState::Failed(_) => ("Failed", Mood::Bad),
    };
    (text.to_owned(), mood)
}

pub fn builds(
    snapshot: &Snapshot,
    filter: &str,
    column: BuildColumn,
    descending: bool,
) -> Vec<Build> {
    let mut shown: Vec<_> = snapshot
        .builds
        .iter()
        .filter(|build| {
            let mut texts = vec![build.name(), build_state(build).0, build.id.clone()];
            texts.extend(build.images.iter().cloned());
            texts.extend(build.folder.clone());
            finds(filter, &texts)
        })
        .cloned()
        .collect();
    let now = Time::now();
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            BuildColumn::Name => natural(&one.name(), &other.name()),
            BuildColumn::State => build_state(one).0.cmp(&build_state(other).0),
            BuildColumn::Took => one.seconds(now).total_cmp(&other.seconds(now)),
            BuildColumn::Started => one.started.cmp(&other.started),
        },
        |one, other| other.started.cmp(&one.started),
    );
    shown
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageColumn {
    Name,
    Used,
    Size,
    Created,
}

/// Whether the container was made of the image.
fn is_of(container: &Container, image: &Image) -> bool {
    container.image_id == image.id || image.tags.contains(&container.image)
}

/// The containers that were made of an image.
pub fn containers_of<'a>(
    image: &'a Image,
    containers: &'a [Container],
) -> impl Iterator<Item = &'a Container> {
    containers
        .iter()
        .filter(|container| is_of(container, image))
}

/// What an image is called: its first tag, or the start of its ID.
pub fn image_name(image: &Image) -> &str {
    image.tags.first().unwrap_or(&image.id)
}

pub fn images(
    snapshot: &Snapshot,
    filter: &str,
    column: ImageColumn,
    descending: bool,
) -> Vec<Used<Image>> {
    let mut shown: Vec<_> = snapshot
        .images
        .iter()
        .filter(|image| {
            let id = std::slice::from_ref(&image.id);
            finds(filter, &[&image.tags[..], id].concat())
        })
        .map(|image| Used::new(image.clone(), &snapshot.containers, is_of))
        .collect();
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            ImageColumn::Name => Ordering::Equal,
            ImageColumn::Used => other.by.len().cmp(&one.by.len()),
            // The largest and the newest first.
            ImageColumn::Size => other.item.size.cmp(&one.item.size),
            ImageColumn::Created => other.item.created.cmp(&one.item.created),
        },
        |one, other| {
            // Those without a name last.
            let key = |one: &Used<Image>| one.item.tags.is_empty();
            let (first, second) = (image_name(&one.item), image_name(&other.item));
            key(one)
                .cmp(&key(other))
                .then_with(|| natural(image(first), image(second)))
        },
    );
    shown
}

/// A column to order volumes by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeColumn {
    Name,
    Used,
    Size,
    Created,
}

/// What the Volumes page has a row for: a volume, or a name whose volume is gone and whose
/// snapshots are still there (ADR 0051).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeRow {
    pub used: Used<Volume>,
    /// Whether Docker has it.
    pub is_there: bool,
    /// The oldest first.
    pub snapshots: Vec<VolumeSnapshot>,
}

impl VolumeRow {
    /// A name whose volume is gone, as its last snapshot knew it.
    fn gone(name: &str, snapshots: Vec<VolumeSnapshot>) -> Option<Self> {
        let of = &snapshots.last()?.of;
        let made = i64::try_from(of.made).ok()?;
        let volume = Volume {
            name: name.to_owned(),
            driver: String::new(),
            created: Timestamp::from_second(made).ok()?.to_string(),
            labels: of.labels.clone().into_iter().collect(),
            is_elsewhere: false,
        };
        Some(Self {
            used: Used {
                item: volume,
                by: Vec::new(),
            },
            is_there: false,
            snapshots,
        })
    }

    pub fn name(&self) -> &str {
        &self.used.item.name
    }

    /// `2 snapshots`, or nothing.
    pub fn count(&self) -> String {
        match self.snapshots.len() {
            0 => String::new(),
            1 => "1 snapshot".to_owned(),
            count => format!("{count} snapshots"),
        }
    }

    /// What the files of all its snapshots add up to.
    pub fn kept(&self) -> u64 {
        self.snapshots.iter().map(|one| one.snapshot.size).sum()
    }

    /// The bytes of its files and of its snapshots, as far as they are known.
    pub fn size(&self, snapshot: &Snapshot) -> Option<u64> {
        let own = snapshot.volume_sizes.get(self.name()).copied();
        let own = own.filter(|_| self.is_there);
        if own.is_none() && self.snapshots.is_empty() {
            return None;
        }
        Some(own.unwrap_or(0) + self.kept())
    }
}

pub fn volumes(
    snapshot: &Snapshot,
    filter: &str,
    column: VolumeColumn,
    descending: bool,
) -> Vec<VolumeRow> {
    let there = snapshot.volumes.iter().map(|volume| {
        let mut kept = snapshot.kept_volumes.iter();
        let kept = kept.find(|one| one.volume == volume.name);
        VolumeRow {
            used: Used::new(volume.clone(), &snapshot.containers, |container, volume| {
                container.volumes.contains(&volume.name)
            }),
            is_there: true,
            snapshots: kept.map_or_else(Vec::new, |one| one.snapshots.clone()),
        }
    });
    // By Docker's own list, which is newer than what was read with the snapshots. One that has
    // only its first volumes may leave out some that are there.
    let has_all = snapshot.all.volumes.is_none();
    let is_gone = |name: &str| !snapshot.volumes.iter().any(|one| one.name == name);
    let gone = snapshot.kept_volumes.iter();
    let gone = gone.filter(|one| is_gone(&one.volume) && (has_all || !one.is_there));
    let gone = gone.filter_map(|one| VolumeRow::gone(&one.volume, one.snapshots.clone()));
    let mut shown: Vec<_> = there
        .chain(gone)
        .filter(|row| {
            let name = std::slice::from_ref(&row.used.item.name);
            finds(filter, &[name, &row.used.by[..]].concat())
        })
        .collect();
    let created = |one: &VolumeRow| Time::parse(&one.used.item.created);
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            VolumeColumn::Name => Ordering::Equal,
            VolumeColumn::Used => other.used.by.len().cmp(&one.used.by.len()),
            VolumeColumn::Size => other.size(snapshot).cmp(&one.size(snapshot)),
            VolumeColumn::Created => created(other).cmp(&created(one)),
        },
        |one, other| {
            // Those Docker named itself last: their names say nothing.
            let is_anonymous = |row: &VolumeRow| row.used.item.is_anonymous();
            (is_anonymous(one).cmp(&is_anonymous(other)))
                .then_with(|| natural(one.name(), other.name()))
        },
    );
    shown
}

/// A column to order networks by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkColumn {
    Name,
    Driver,
    Subnet,
    Used,
}

pub fn networks(
    snapshot: &Snapshot,
    filter: &str,
    column: NetworkColumn,
    descending: bool,
) -> Vec<Used<Network>> {
    let mut shown: Vec<_> = snapshot
        .networks
        .iter()
        .map(|network| {
            Used::new(
                network.clone(),
                &snapshot.containers,
                |container, network| container.networks.contains(&network.name),
            )
        })
        .filter(|used| {
            let own = [used.item.name.clone(), used.item.driver.clone()];
            finds(filter, &[&own[..], &used.item.subnets, &used.by].concat())
        })
        .collect();
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            NetworkColumn::Name => Ordering::Equal,
            NetworkColumn::Driver => one.item.driver.cmp(&other.item.driver),
            NetworkColumn::Subnet => {
                let subnet = |one: &Used<Network>| one.item.subnets.first().cloned();
                let (one, other) = (subnet(one), subnet(other));
                (one.is_none().cmp(&other.is_none()))
                    .then_with(|| natural(&one.unwrap_or_default(), &other.unwrap_or_default()))
            }
            NetworkColumn::Used => other.by.len().cmp(&one.by.len()),
        },
        |one, other| natural(&one.item.name, &other.item.name),
    );
    shown
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileColumn {
    Name,
    Size,
    Modified,
}

/// Whether there is something to go into, through a symlink too.
pub fn is_folder(entry: &Entry) -> bool {
    let leads_to = entry.link.as_ref().and_then(|link| link.leads_to);
    entry.kind == FileKind::Folder || leads_to == Some(FileKind::Folder)
}

/// Puts a folder's entries in order: the folders in it first.
pub fn sort_files(entries: &mut [Entry], column: FileColumn, descending: bool) {
    sort(
        entries,
        descending,
        |one, other| match column {
            FileColumn::Name => Ordering::Equal,
            FileColumn::Size => other.size.cmp(&one.size),
            FileColumn::Modified => other.modified.cmp(&one.modified),
        },
        |one, other| natural(&one.name.to_string(), &other.name.to_string()),
    );
    entries.sort_by_key(|entry| !is_folder(entry));
}

/// Whether every word of `filter` is somewhere in `texts`.
pub fn finds(filter: &str, texts: &[String]) -> bool {
    filter.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        texts.iter().any(|text| text.to_lowercase().contains(&word))
    })
}

/// Sorts by `by`, turned around when `descending`, and equals by `then`,
/// which is never turned around.
pub fn sort<T>(
    list: &mut [T],
    descending: bool,
    by: impl Fn(&T, &T) -> Ordering,
    then: impl Fn(&T, &T) -> Ordering,
) {
    // A list by its name alone has nothing else to turn around.
    let only_then = list
        .windows(2)
        .all(|pair| by(&pair[0], &pair[1]) == Ordering::Equal);
    list.sort_by(|one, other| {
        let order = by(one, other);
        if only_then {
            let order = then(one, other);
            if descending { order.reverse() } else { order }
        } else if descending {
            order.reverse().then_with(|| then(one, other))
        } else {
            order.then_with(|| then(one, other))
        }
    });
}

/// The order a person expects: `web-2` before `web-10`, capitals ignored.
pub fn natural(one: &str, other: &str) -> Ordering {
    let (mut a, mut b) = (one.chars().peekable(), other.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return one.cmp(other),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        if !(digits.is_empty() && digit == '0') {
                            digits.push(digit);
                        }
                    }
                    (digits.len(), digits)
                };
                let order = number(&mut a).cmp(&number(&mut b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::files::{Link, Name};

    #[test]
    fn what_an_update_stops() {
        let container = |name: &str, state: &str| {
            Container::read(&json!({ "Id": name, "Names": [format!("/{name}")], "State": state }))
        };
        let mut snapshot = Snapshot {
            containers: vec![container("old", "exited")].into(),
            ..Snapshot::default()
        };
        assert_eq!(what_stops(&snapshot), None);
        let mut stops = |count: usize| {
            let up = (1..=count).map(|number| container(&format!("web-{number}"), "running"));
            snapshot.containers = Arc::new(up.collect());
            what_stops(&snapshot).unwrap()
        };
        assert_eq!(stops(1), "web-1");
        assert_eq!(stops(3), "web-1, web-2 and web-3");
        assert_eq!(
            stops(12),
            "web-1, web-2, web-3, web-4, web-5 and 7 more containers"
        );
        snapshot.builds = Arc::new(vec![Build {
            id: String::new(),
            state: BuildState::Running,
            images: Default::default(),
            folder: None,
            file: String::new(),
            target: None,
            arguments: Default::default(),
            platforms: None,
            file_path: None,
            labels: Default::default(),
            network: None,
            has_contexts: false,
            made: Vec::new(),
            source: None,
            started: Default::default(),
            ended: None,
            steps: 0,
            cached: 0,
            warnings: 0,
        }]);
        snapshot.containers = Arc::default();
        assert_eq!(what_stops(&snapshot).unwrap(), "a build");
    }

    #[test]
    fn folders_come_first() {
        let entry = |name: &str, kind, size, leads_to| Entry {
            name: Name::new(name.as_bytes()),
            kind,
            size,
            mode: 0o644,
            uid: 0,
            gid: 0,
            modified: 0,
            link: (kind == FileKind::Link).then(|| Link {
                to: Name::new(b"there"),
                leads_to,
            }),
        };
        let mut entries = [
            entry("a10", FileKind::File, 5, None),
            entry("a9", FileKind::File, 1, None),
            entry("bin", FileKind::Link, 0, Some(FileKind::Folder)),
            entry("lost", FileKind::Link, 0, None),
            entry("zoo", FileKind::Folder, 0, None),
        ];
        let mut sorted = |column, descending| {
            sort_files(&mut entries, column, descending);
            entries
                .iter()
                .map(|entry| entry.name.to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(sorted(FileColumn::Name, false), "bin zoo a9 a10 lost");
        assert_eq!(sorted(FileColumn::Name, true), "zoo bin lost a10 a9");
        assert_eq!(sorted(FileColumn::Size, false), "bin zoo a10 a9 lost");
    }

    #[test]
    fn moments_by_the_clock_here() {
        let now: ZonedDateTime = "2026-12-24T19:00[America/Sao_Paulo]".parse().unwrap();
        let then = |text: &str| {
            let then: Timestamp = text.parse().unwrap();
            moment_at(then.as_second().try_into().unwrap(), &now)
        };
        assert_eq!(then("2026-12-23T17:05:09Z"), "14:05 on 23 December");
        assert_eq!(then("2026-01-01T02:00:00Z"), "23:00 on 31 December 2025");
    }

    #[test]
    fn times_it_took() {
        assert_eq!(took(0.161), "0.2 s");
        assert_eq!(took(9.96), "10 s");
        assert_eq!(took(65.2), "1 min 5 s");
        assert_eq!(took(7500.), "2 h 5 min");
    }

    #[test]
    fn sizes_read_as_docker_s() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1_000, "1.0 kB"),
            (99_960, "100 kB"),
            (999_600, "1.0 MB"),
            (1_234_567_890, "1.2 GB"),
        ] {
            assert_eq!(Size(bytes).to_string(), text);
        }
    }

    #[test]
    fn ages_in_their_largest_unit() {
        let day = 86_400;
        for (seconds, text) in [
            (-5, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (7199, "1 hour ago"),
            (3 * day, "3 days ago"),
            (15 * day, "2 weeks ago"),
            (400 * day, "1 year ago"),
        ] {
            assert_eq!(ago(1_000_000_000 - seconds, 1_000_000_000), text);
        }
    }

    #[test]
    fn images_without_their_registry() {
        assert_eq!(image("ghcr.io/me/app:1"), "me/app:1");
        assert_eq!(image("localhost:5000/app"), "app");
        assert_eq!(image("me/app"), "me/app");
        assert_eq!(image("redis:8"), "redis:8");
        assert_eq!(image("sha256:0123456789abcdef"), "sha256:0123456789ab");
    }

    #[test]
    fn numbers_in_names_count_as_numbers() {
        let mut names = ["web-10", "Web-2", "web-2b", "api", "web-02", "web"];
        names.sort_by(|one, other| natural(one, other));
        assert_eq!(names, ["api", "web", "Web-2", "web-02", "web-2b", "web-10"]);
    }

    fn container(name: &str, state: &str, status: &str, port: Option<u16>) -> Container {
        Container::read(&json!({
            "Names": [format!("/{name}")], "Image": "img", "State": state, "Status": status,
            "Ports": port.map(|port| vec![json!({
                "PrivatePort": 80, "PublicPort": port, "Type": "tcp",
            })]),
        }))
    }

    #[test]
    fn states_in_words() {
        let words = |state: &str, status: &str| super::state(&container("x", state, status, None));
        assert_eq!(
            words("running", "Up 1 hour"),
            ("Running".into(), Mood::Good)
        );
        assert_eq!(
            words("running", "Up 1 hour (unhealthy)"),
            ("Unhealthy".into(), Mood::Bad)
        );
        assert_eq!(
            words("exited", "Exited (0) 1 hour ago"),
            ("Stopped".into(), Mood::Quiet)
        );
        assert_eq!(
            words("exited", "Exited (1) 1 hour ago"),
            ("Failed (1)".into(), Mood::Bad)
        );
    }

    fn snapshot() -> Snapshot {
        let service = |name: &str, state: &str, status: &str, volume: &str| {
            Container::read(&json!({
                "Id": name, "Names": [format!("/shop-{name}-1")], "State": state,
                "Status": status, "Image": format!("me/{name}"), "ImageID": format!("sha256:{name}"),
                "Mounts": [{ "Type": "volume", "Name": volume }],
                "NetworkSettings": { "Networks": { "shop_default": {} } },
                "Labels": { "com.docker.compose.project": "shop", "com.docker.compose.service": name },
            }))
        };
        let image = |id: &str, tags: &[&str], size: u64| {
            Image::read(&json!({ "Id": format!("sha256:{id}"), "RepoTags": tags, "Size": size }))
        };
        let volume = |name: &str, labels: &[&str]| {
            let labels: std::collections::BTreeMap<_, _> =
                labels.iter().map(|label| (*label, "")).collect();
            Volume::read(&json!({ "Name": name, "Labels": labels }))
        };
        Snapshot {
            containers: vec![
                service("db", "running", "Up 1 hour (healthy)", "data"),
                service("web", "exited", "Exited (1) 1 hour ago", "cache"),
                container("alone", "running", "Up 1 hour", None),
            ]
            .into(),
            images: vec![
                image("old", &[], 9),
                image("db", &["ghcr.io/z/db:1", "db:1"], 5),
                image("web", &["me/web"], 7),
            ]
            .into(),
            volumes: vec![
                volume("0f0f", &["com.docker.volume.anonymous"]),
                volume("data", &[]),
                volume("cache", &[]),
            ]
            .into(),
            networks: vec![
                Network::read(&json!({ "Name": "bridge", "Driver": "bridge" })),
                Network::read(&json!({
                    "Name": "shop_default", "Driver": "bridge",
                    "IPAM": { "Config": [{ "Subnet": "172.18.0.0/16" }] },
                })),
            ]
            .into(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_project_is_as_well_as_its_worst_service() {
        let found = projects(&snapshot(), "web", ProjectColumn::Name, false);
        assert_eq!(found.len(), 1, "found by what is in it");
        assert_eq!(found[0].containers.len(), 2, "and shown whole");
        assert_eq!(
            project_state(&found[0]),
            ("1 of 2 running".to_owned(), Mood::Bad)
        );
    }

    #[test]
    fn what_uses_what() {
        let snapshot = snapshot();
        let images = images(&snapshot, "", ImageColumn::Name, false);
        let names: Vec<_> = images.iter().map(|used| image_name(&used.item)).collect();
        assert_eq!(names, ["me/web", "ghcr.io/z/db:1", "sha256:old"]);
        assert_eq!(images[1].by, ["shop-db-1"], "by its ID");
        assert_eq!(images[2].count(), "");
        let largest = super::images(&snapshot, "", ImageColumn::Size, false);
        assert_eq!(largest[0].item.size, 9);

        let volumes = volumes(&snapshot, "", VolumeColumn::Name, false);
        let names: Vec<_> = volumes.iter().map(VolumeRow::name).collect();
        assert_eq!(names, ["cache", "data", "0f0f"]);
        assert_eq!(volumes[0].used.count(), "1 container");
        let by_user = super::volumes(&snapshot, "shop-db", VolumeColumn::Name, false);
        assert_eq!(by_user[0].name(), "data");

        let networks = networks(&snapshot, "", NetworkColumn::Used, false);
        assert_eq!(networks[0].item.name, "shop_default");
        assert_eq!(networks[0].count(), "2 containers");
        let by_subnet = super::networks(&snapshot, "", NetworkColumn::Subnet, false);
        assert_eq!(by_subnet[1].item.name, "bridge", "without one, last");
    }

    #[test]
    fn containers_found_and_in_order() {
        let all = [
            container("web-10", "running", "Up 1 hour", Some(8080)),
            container("web-2", "exited", "Exited (1) 1 hour ago", None),
            container("db", "running", "Up 1 hour", Some(5432)),
        ];
        let names = |filter: &str, column, descending| -> Vec<String> {
            containers(&all, filter, column, descending)
                .into_iter()
                .map(|one| one.name)
                .collect()
        };
        use ContainerColumn::*;
        assert_eq!(names("", Name, false), ["db", "web-2", "web-10"]);
        assert_eq!(names("", Name, true), ["web-10", "web-2", "db"]);
        assert_eq!(names("", State, false), ["db", "web-10", "web-2"]);
        assert_eq!(names("", State, true), ["web-2", "db", "web-10"]);
        assert_eq!(names("", Ports, false), ["db", "web-10", "web-2"]);
        assert_eq!(names("WEB running", Name, false), ["web-10"]);
        assert_eq!(names("8080", Name, false), ["web-10"]);
        assert!(names("nothing", Name, false).is_empty());
    }

    #[test]
    fn machines_are_found_and_ordered() {
        let machine = |name: &str, distro: &str, running, rest| Machine {
            name: name.into(),
            distro: distro.into(),
            release: if distro == "arch" { "latest" } else { "26.04" }.into(),
            running,
            ports: Vec::new(),
            shells: 0,
            windows: 0,
            left: Vec::new(),
            rest,
            choices: Default::default(),
            ssh: Default::default(),
            commands: false,
            snapshots: Vec::new(),
            clones: false,
        };
        let port = |port, protocol, taken| MachinePort {
            port,
            protocol,
            taken,
        };
        let all = [
            machine("work", "ubuntu", false, Rest::Off),
            machine("dev-10", "ubuntu", false, Rest::Asleep),
            Machine {
                ports: vec![
                    port(1194, Protocol::Udp, false),
                    port(5432, Protocol::Tcp, true),
                ],
                ..machine("dev-2", "arch", true, Rest::WithTheVm)
            },
        ];
        let screen = Computer {
            name: "desk".into(),
            kept: computer::Kept {
                system: "hideos".into(),
                edition: "workstation".into(),
                choices: computer::Choices {
                    cpus: 4,
                    memory: 4 << 30,
                    sharp: false,
                },
            },
            now: Some(computer::Now {
                on: true,
                shown: true,
                ..Default::default()
            }),
            error: None,
        };
        let page = Snapshot {
            machines: all.to_vec().into(),
            computers: vec![screen.clone()].into(),
            ..Snapshot::default()
        };
        let names = |filter: &str, column, descending| -> Vec<String> {
            let found = machines(&page, filter, column, descending);
            found.iter().map(|one| one.name().to_owned()).collect()
        };
        use MachineColumn::*;
        assert_eq!(names("", Name, false), ["desk", "dev-2", "dev-10", "work"]);
        assert_eq!(names("", State, false), ["desk", "dev-2", "dev-10", "work"]);
        assert_eq!(names("", System, true), ["dev-10", "work", "desk", "dev-2"]);
        assert_eq!(names("", Use, false), ["desk", "dev-2", "dev-10", "work"]);
        assert_eq!(names("hideos work", Name, false), ["desk"]);
        let state = |now: Option<computer::Now>, error: Option<&str>| {
            let error = error.map(str::to_owned);
            let computer = Computer {
                now,
                error,
                ..screen.clone()
            };
            computer_state(&computer).0
        };
        let on = computer::Now {
            on: true,
            ..Default::default()
        };
        assert_eq!(state(None, None), "Off");
        assert_eq!(state(None, Some("its disk is gone")), "Failed");
        assert_eq!(state(Some(Default::default()), None), "Starting");
        assert_eq!(state(Some(on), None), "Running");
        let installing = computer::Now {
            installing: Some(0),
            ..on
        };
        assert_eq!(state(Some(installing), None), "Installing");
        let leaving = computer::Now {
            leaving: true,
            ..on
        };
        assert_eq!(state(Some(leaving), None), "Turning off");
        let stays_on = computer::Now {
            stays_on: true,
            ..on
        };
        assert_eq!(state(Some(stays_on), None), "Still on");
        let stands = computer::Now {
            disk_full: true,
            ..stays_on
        };
        assert_eq!(state(Some(stands), None), "Disk full");
        assert_eq!(names("arch linux", Name, false), ["dev-2"]);
        assert_eq!(names("5432", Name, false), ["dev-2"]);
        assert_eq!(system(&all[2]), "Arch Linux");
        assert_eq!(machine_ports(&all[2]), "1194/udp, 5432 (taken)");
        assert_eq!(machine_use(&all[2], true), "port 1194");
        assert_eq!(machine_use(&all[0], false), "");
        let snapshot = Snapshot {
            machines: all.to_vec().into(),
            ..Snapshot::default()
        };
        assert_eq!(what_stops(&snapshot).unwrap(), "the machine dev-2");

        let mut all = all;
        all[2].ports = vec![
            port(80, Protocol::Tcp, true),
            port(3000, Protocol::Tcp, false),
            port(5432, Protocol::Tcp, true),
            port(1194, Protocol::Udp, false),
        ];
        let mut snapshot = Snapshot {
            machines: all.to_vec().into(),
            domains: Some(80),
            ..Snapshot::default()
        };
        let address = machine_address(&all[2], &snapshot);
        assert_eq!(address.as_deref(), Some("http://dev-2.hidecore.localhost"));
        assert_eq!(machine_address(&all[1], &snapshot), None, "it is asleep");
        let ports = |snapshot: &Snapshot| -> Vec<Option<String>> {
            let ports = all[2].ports.iter();
            ports
                .map(|port| machine_port_address(&all[2], port, snapshot))
                .collect()
        };
        let by_name = Some("http://80.dev-2.hidecore.localhost".to_owned());
        let here = Some("http://localhost:3000".to_owned());
        assert_eq!(ports(&snapshot), [by_name, here.clone(), None, None]);
        let shop = "http://shop.hidecore.localhost:7080";
        assert_eq!(over_https(shop, &snapshot), None);
        snapshot.https = Some(Https::On { port: 443 });
        let secure = over_https(shop, &snapshot);
        assert_eq!(secure.as_deref(), Some("https://shop.hidecore.localhost"));
        assert_eq!(over_https("http://localhost:80", &snapshot), None);
        let pages = machine_pages(&all[2], &snapshot);
        let name = "dev-2.hidecore.localhost";
        let (plain, secure) = (format!("http://{name}"), format!("https://{name}"));
        let by_port = format!("http://80.{name}");
        assert_eq!(
            pages,
            [&plain, &secure, &by_port, here.as_ref().unwrap()].map(String::as_str)
        );
        assert!(machine_pages(&all[1], &snapshot).is_empty());
        snapshot.domains = None;
        assert_eq!(ports(&snapshot), [None, here, None, None]);
    }

    #[test]
    fn whose_certificates() {
        let with = |count: usize| {
            trusted(&Certificates {
                names: (1..=count).map(|name| format!("CA {name}")).collect(),
                registries: Vec::new(),
                changed: false,
            })
        };
        assert_eq!(with(0), None);
        assert_eq!(
            with(2).unwrap(),
            "The engine trusts what was added to this computer: CA 1, CA 2."
        );
        assert!(with(5).unwrap().ends_with("CA 5."));
        assert!(with(7).unwrap().ends_with("CA 5 and 2 more."));
        let registry = Certificates {
            names: Vec::new(),
            registries: vec!["shop.test".into()],
            changed: false,
        };
        assert_eq!(
            trusted(&registry).unwrap(),
            "The engine has certificates for single registries: shop.test."
        );
    }

    #[test]
    fn a_port_that_is_not_there_says_so() {
        let port = |host, container, protocol: &str| Port {
            host: Some(host),
            container,
            protocol: protocol.to_owned(),
        };
        let lost_ports = [
            LostPort {
                port: 80,
                protocol: Protocol::Tcp,
                why: Lost::Kept,
            },
            LostPort {
                port: 5432,
                protocol: Protocol::Tcp,
                why: Lost::Taken,
            },
        ];
        let why = |port: &Port| lost(port, &lost_ports).map(why_lost).unwrap_or_default();
        assert!(why(&port(80, 80, "tcp")).ends_with("ip_unprivileged_port_start=80"));
        assert!(why(&port(5432, 5432, "tcp")).starts_with("Port 5432 is taken"));
        assert_eq!(why(&port(5432, 5432, "udp")), "");
        assert_eq!(why(&port(8080, 80, "tcp")), "");
    }
}
