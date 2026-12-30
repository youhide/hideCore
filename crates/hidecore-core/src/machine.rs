//! Linux machines (ADR 0023): which there can be, what they are made with, and
//! how a session in one travels.

use serde::{Deserialize, Serialize};

use crate::domains::is_web;
use crate::guest::Protocol;

/// A distribution hideCore makes machines of.
#[derive(Debug, PartialEq, Eq)]
pub struct Distro {
    /// As it is asked for: `ubuntu`.
    pub id: &'static str,
    pub title: &'static str,
    /// Its supported releases, by the tags of its images. The first is what
    /// one gets without asking.
    pub releases: &'static [&'static str],
    /// The repositories that have its images, in the order they are tried.
    pub repositories: &'static [&'static str],
    /// What there is in place of images for Apple silicon.
    pub archive: Option<Archive>,
}

/// A whole system in one file, with a signature beside it.
#[derive(Debug, PartialEq, Eq)]
pub struct Archive {
    /// Whose it is, if not the distribution's own.
    pub title: &'static str,
    pub url: &'static str,
    /// When the oldest one to take was signed, in seconds since the Unix epoch:
    /// an older one was replaced by it.
    pub not_before: u32,
}

impl Distro {
    /// The archive its machines are made from on this computer, if they are
    /// not made from an image.
    pub fn archive_here(&self) -> Option<&Archive> {
        self.archive_for(std::env::consts::ARCH)
    }

    fn archive_for(&self, processor: &str) -> Option<&Archive> {
        self.archive.as_ref().filter(|_| processor == "aarch64")
    }

    /// What it is called on this computer.
    pub fn title_here(&self) -> &'static str {
        self.archive_here()
            .map_or(self.title, |archive| archive.title)
    }
}

pub const DISTROS: [Distro; 5] = [
    Distro {
        id: "ubuntu",
        title: "Ubuntu",
        releases: &["26.04", "24.04"],
        // Docker Hub limits how much an address may pull.
        repositories: &[
            "docker.io/library/ubuntu",
            "public.ecr.aws/docker/library/ubuntu",
        ],
        archive: None,
    },
    Distro {
        id: "debian",
        title: "Debian",
        releases: &["13", "12"],
        repositories: &[
            "docker.io/library/debian",
            "public.ecr.aws/docker/library/debian",
        ],
        archive: None,
    },
    Distro {
        id: "fedora",
        title: "Fedora",
        releases: &["45", "44"],
        repositories: &[
            "registry.fedoraproject.org/fedora",
            "docker.io/library/fedora",
        ],
        archive: None,
    },
    Distro {
        id: "arch",
        title: "Arch Linux",
        // It has no releases: this is what its images are called.
        releases: &["latest"],
        repositories: &[
            "docker.io/archlinux/archlinux",
            "quay.io/archlinux/archlinux",
        ],
        // Arch itself is for x86_64 only: this is another project's (ADR 0023,
        // 2). It has no TLS.
        archive: Some(Archive {
            title: "Arch Linux ARM",
            url: "http://os.archlinuxarm.org/os/ArchLinuxARM-aarch64-latest.tar.gz",
            not_before: 1_785_933_702,
        }),
    },
    Distro {
        id: "alpine",
        title: "Alpine",
        releases: &["3.25", "3.24"],
        repositories: &[
            "docker.io/library/alpine",
            "public.ecr.aws/docker/library/alpine",
        ],
        archive: None,
    },
];

/// Finds what `ubuntu` or `ubuntu:24.04` asks for.
pub fn find(asked: &str) -> Result<(&'static Distro, &'static str), String> {
    let (id, release) = match asked.split_once(':') {
        Some((id, release)) => (id, Some(release)),
        None => (asked, None),
    };
    let distro = DISTROS
        .iter()
        .find(|distro| distro.id == id)
        .ok_or_else(|| {
            let ids: Vec<_> = DISTROS.iter().map(|distro| distro.id).collect();
            format!("no distribution called {id}: there is {}", ids.join(", "))
        })?;
    let Some(release) = release else {
        return Ok((distro, distro.releases[0]));
    };
    let release = distro
        .releases
        .iter()
        .find(|one| **one == release)
        .ok_or_else(|| {
            format!(
                "no {} {release}: there is {}",
                distro.title,
                distro.releases.join(", ")
            )
        })?;
    Ok((distro, release))
}

/// Whether a machine can be called `name`: it is its host name, and a part of
/// `<name>.hidecore.localhost`.
pub fn check_name(name: &str) -> Result<(), String> {
    if name == "docker" {
        return Err("docker is the environment of hideCore's own Docker".to_owned());
    }
    check(name, "a machine")
}

/// Whether a snapshot of a machine can be called `name`: it is the name of a folder.
pub fn check_snapshot_name(name: &str) -> Result<(), String> {
    check(name, "a snapshot")
}

fn check(name: &str, what: &str) -> Result<(), String> {
    const LONGEST: usize = 40;
    let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    if name.is_empty()
        || name.len() > LONGEST
        || !name.bytes().all(allowed)
        || name.starts_with('-')
        || name.ends_with('-')
    {
        return Err(format!(
            "{what} cannot be called {name:?}: use up to {LONGEST} lower-case letters, digits \
             and dashes"
        ));
    }
    Ok(())
}

/// A folder of the host's that a machine sees at the same path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub path: String,
    #[serde(default)]
    pub read_only: bool,
}

impl Share {
    /// Reads `PATH` or `PATH:ro`.
    pub fn parse(text: &str) -> Self {
        let (path, read_only) = match text.strip_suffix(":ro") {
            Some(path) => (path, true),
            None => (text, false),
        };
        Self {
            path: path.to_owned(),
            read_only,
        }
    }
}

/// What a new machine is made with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMachine {
    pub name: String,
    pub distro: String,
    pub release: String,
    /// The user it gets, with the name they have on the host.
    pub user: String,
    /// The host's time zone, such as `America/Sao_Paulo`.
    pub zone: Option<String>,
    #[serde(flatten)]
    pub choices: Choices,
}

/// What the user chooses for a machine, when it is made and later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    /// Its own list of the host's folders. `None`: it follows the setting,
    /// also when that changes.
    pub shares: Option<Vec<Share>>,
    /// Whether the ports it listens on are on the host's `localhost`, too.
    pub ports: bool,
    /// `true`: it starts with the VM and never goes to sleep. `false`: it goes
    /// to sleep when nobody uses it. `None`: it does as the setting says.
    pub keep_running: Option<bool>,
    /// Whether its programs can open windows on this computer's desktop (ADR 0040). Not
    /// for a machine that was made before there was the choice.
    pub windows: bool,
    /// Whether it gets `/dev/kvm`, to run virtual machines of its own (ADR 0041). It counts
    /// from its next start.
    pub virtual_machines: bool,
    /// The serial ports that it gets while Linux has them, by their
    /// [names there](crate::usb::Device::link) (ADR 0046).
    pub devices: Vec<String>,
}

impl Choices {
    /// What a new machine has unless the user chooses otherwise.
    pub fn of_a_new_one() -> Self {
        Self {
            windows: true,
            ..Self::default()
        }
    }
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            shares: None,
            ports: true,
            keep_running: None,
            windows: false,
            virtual_machines: false,
            devices: Vec::new(),
        }
    }
}

/// How a machine is while it does not run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rest {
    /// The user turned it off, from inside or from outside.
    #[default]
    Off,
    /// Nobody used it. The next shell starts it.
    Asleep,
    /// It ran when the VM stopped.
    WithTheVm,
}

/// A port a machine listens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Port {
    pub port: u16,
    pub protocol: Protocol,
    /// Something else has the number on the host, so it leads elsewhere there.
    pub taken: bool,
}

/// A machine, as clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub name: String,
    pub distro: String,
    pub release: String,
    pub running: bool,
    /// What it listens on, while it runs.
    #[serde(default)]
    pub ports: Vec<Port>,
    /// How many shells are open in it.
    #[serde(default)]
    pub shells: u32,
    /// How many of its programs are connected to have windows on the host's screen, where the
    /// guest's compositor sees to them (ADR 0040, 5).
    #[serde(default)]
    pub windows: u32,
    /// The programs that shells left running, by their names.
    #[serde(default)]
    pub left: Vec<String>,
    /// How it is while it does not run.
    #[serde(default)]
    pub rest: Rest,
    #[serde(default)]
    pub choices: Choices,
    #[serde(default)]
    pub ssh: Ssh,
    /// Whether its programs may run commands on the host. Only the daemon knows:
    /// what the guest says here counts for nothing.
    #[serde(default)]
    pub commands: bool,
    /// What it was, at some time before, the oldest first.
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    /// Whether the disk it is on can have the same blocks in two files: a snapshot then
    /// takes no room at first, and the machine does not have to stop for it.
    #[serde(default)]
    pub clones: bool,
}

/// A machine's files as they were (ADR 0037).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub name: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// What its files add up to. Much of that may be shared with the machine's.
    pub size: u64,
}

/// How the step begins in which a machine that was shut down for a [`MachineJob`] starts again.
/// What was asked for is done by then, or was given up.
pub const STARTING: &str = "Starting ";

/// The step in which what was copied gets to the disk, where only then it counts. It may come after
/// [`STARTING`]: the machine does not wait for it.
pub const WRITING: &str = "Writing it to the disk";

/// The step in which a machine goes to the machines' own disk, before anything else is done with it
/// (ADR 0037, 2).
pub const MOVING: &str = "Moving all its files to the machines' disk, this once";

/// What takes a while with a machine that is there (ADR 0037). Answered with
/// [`Progress`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachineJob {
    /// Keeps the machine's files as they are, as `snapshot`.
    Snapshot {
        name: String,
        snapshot: String,
        /// It may be shut down meanwhile, where the disk cannot clone.
        stop: bool,
    },
    /// Puts the files of `snapshot` in the place of the machine's, which is shut down for
    /// that.
    Back {
        name: String,
        snapshot: String,
        /// The files that go away become a snapshot of this name.
        keep: Option<String>,
    },
    /// Makes a second machine.
    Copy {
        name: String,
        /// Of this snapshot, or of the machine as it is.
        from: Option<String>,
        to: String,
        stop: bool,
    },
}

/// What a copy of a machine's files needs, and what there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    /// What its files take, in bytes.
    pub size: u64,
    /// What may be taken of the disk, so that some of it stays free.
    pub room: u64,
    /// The machine is on a disk where a copy needs its room, and there is one for machines where
    /// it does not (ADR 0037, 2): what it takes to move there.
    #[serde(default)]
    pub moves: Option<Move>,
}

/// What it takes to move a machine to the disk where files share their blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Move {
    /// All of the machine with its snapshots, in bytes.
    pub size: u64,
    /// What may be taken of that disk.
    pub room: u64,
}

/// How much of a disk may be taken, of `free` bytes, by a copy: 2 GB of it stay free, or a
/// tenth of a disk that has less than twenty.
pub fn room(free: u64, whole: u64) -> u64 {
    const STAYS: u64 = 2_000_000_000;
    free.saturating_sub(STAYS.min(whole / 10))
}

/// What `ssh` on the host has to know of a machine. It comes from inside it:
/// whatever writes it to the user's files checks it first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ssh {
    /// The name of its user.
    pub user: String,
    /// The public half of its host key, as `ssh-ed25519 AAAA…`.
    pub host_key: String,
}

/// What `ssh` calls a machine.
pub fn ssh_host(name: &str) -> String {
    format!("{name}.hidecore")
}

/// Why a machine that runs does not go to sleep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InUse {
    Shells(u32),
    /// Programs with windows, or that may open some.
    Windows(u32),
    /// Something that a shell left running.
    Left(String),
    Port(Port),
    /// It was chosen so.
    Kept,
}

impl Machine {
    /// Whether it starts with the VM.
    pub fn returns(&self) -> bool {
        self.choices.keep_running == Some(true) && self.rest != Rest::Off
    }

    /// As it is after the VM stopped.
    pub fn without_the_vm(&mut self) {
        self.running = false;
        self.ports.clear();
        self.shells = 0;
        self.windows = 0;
        self.left.clear();
    }

    /// Why it does not go to sleep, if it does not. `sleep` is whether machines
    /// do when nobody uses them, for those without a choice of their own.
    pub fn in_use(&self, sleep: bool) -> Option<InUse> {
        if self.shells > 0 {
            return Some(InUse::Shells(self.shells));
        }
        if self.windows > 0 {
            return Some(InUse::Windows(self.windows));
        }
        // `tmux` says more than the shells in it.
        const SHELLS: [&str; 6] = ["ash", "bash", "dash", "fish", "sh", "zsh"];
        let says = |name: &&String| !SHELLS.contains(&name.as_str());
        if let Some(name) = self.left.iter().find(says).or(self.left.first()) {
            return Some(InUse::Left(name.clone()));
        }
        // One that something else has on the host is of no use there, unless the
        // machine's name leads to it.
        let by_name = |port: &Port| port.protocol == Protocol::Tcp && is_web(port.port);
        let mut ports = self.ports.iter();
        if let Some(port) = ports.find(|port| !port.taken || by_name(port)) {
            return Some(InUse::Port(*port));
        }
        self.choices
            .keep_running
            .unwrap_or(!sleep)
            .then_some(InUse::Kept)
    }
}

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shells(1) => write!(f, "a shell"),
            Self::Shells(shells) => write!(f, "{shells} shells"),
            Self::Windows(1) => write!(f, "a program with windows"),
            Self::Windows(programs) => write!(f, "{programs} programs with windows"),
            Self::Left(name) => write!(f, "{name}"),
            Self::Port(port) => write!(f, "port {}", port.port),
            Self::Kept => write!(f, "your choice"),
        }
    }
}

/// The steps a machine is made in, in order, as [`Progress::Step`] tells them. The last
/// is the first start, which who asked for the machine asks for.
pub const STEPS: [&str; 4] = [
    "Getting the system",
    "Unpacking it",
    "Installing its programs",
    "Starting it",
];

/// How a long request goes, until [`Self::Done`] or [`Self::Failed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Progress {
    /// What happens now, for the user, such as one of [`STEPS`].
    Step {
        text: String,
    },
    /// Bytes of that step, where they can be counted.
    Bytes {
        done: u64,
        total: u64,
    },
    /// What that step is at, and how much of it is done. A `total` of 0 where
    /// that is not known.
    Doing {
        text: String,
        done: u64,
        total: u64,
    },
    Done,
    Failed {
        message: String,
    },
}

/// What to run in a machine, as its user or its root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub machine: String,
    /// As root instead of the user.
    #[serde(default)]
    pub root: bool,
    /// The program and its arguments. Empty: the shell of whom it is for.
    pub command: Vec<String>,
    /// The folder to begin in, if the machine has it. That one's home
    /// otherwise.
    pub folder: Option<String>,
    /// The terminal it runs in. `None`: its input, output and errors are three
    /// plain streams.
    pub terminal: Option<Terminal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    /// `$TERM`.
    pub kind: String,
    pub size: Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

/// A piece of a running session, in either direction. On the wire: a byte that
/// says which, a big-endian `u32` with the length, and that many bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// To the program. An empty one is the end of its input.
    Input(Vec<u8>),
    /// The terminal has another size now.
    Resize(Size),
    Output(Vec<u8>),
    /// Only without a terminal, which has one stream for both.
    Errors(Vec<u8>),
    /// The program ended, with this code: the last piece.
    Exit(i32),
}

/// The most bytes in one [`Piece`].
pub const MAX_PIECE: usize = 64 << 10;

const PIECE_HEADER: usize = 5;

impl Piece {
    pub fn encode(&self) -> Vec<u8> {
        let number;
        let (kind, bytes): (u8, &[u8]) = match self {
            Self::Input(bytes) => (0, bytes),
            Self::Resize(size) => {
                let [a, b] = size.columns.to_be_bytes();
                let [c, d] = size.rows.to_be_bytes();
                number = [a, b, c, d];
                (1, &number)
            }
            Self::Output(bytes) => (2, bytes),
            Self::Errors(bytes) => (3, bytes),
            Self::Exit(code) => {
                number = code.to_be_bytes();
                (4, &number)
            }
        };
        debug_assert!(bytes.len() <= MAX_PIECE);
        let mut frame = Vec::with_capacity(PIECE_HEADER + bytes.len());
        frame.push(kind);
        frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        frame.extend_from_slice(bytes);
        frame
    }
}

/// Collects bytes and splits them into [`Piece`]s.
#[derive(Debug, Default)]
pub struct Pieces {
    buffer: Vec<u8>,
}

impl Pieces {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next whole piece, or `None` until more bytes arrive. After an error
    /// the connection is out of step.
    pub fn next_piece(&mut self) -> Result<Option<Piece>, String> {
        let Some(&[kind, a, b, c, d]) = self.buffer.first_chunk::<PIECE_HEADER>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes([a, b, c, d]) as usize;
        if len > MAX_PIECE {
            return Err(format!("a piece of {len} bytes"));
        }
        if self.buffer.len() < PIECE_HEADER + len {
            return Ok(None);
        }
        let bytes = self.buffer[PIECE_HEADER..PIECE_HEADER + len].to_vec();
        self.buffer.drain(..PIECE_HEADER + len);
        let number = || <[u8; 4]>::try_from(&bytes[..]).map_err(|_| "a cut number".to_owned());
        Ok(Some(match kind {
            0 => Piece::Input(bytes),
            1 => {
                let [a, b, c, d] = number()?;
                Piece::Resize(Size {
                    columns: u16::from_be_bytes([a, b]),
                    rows: u16::from_be_bytes([c, d]),
                })
            }
            2 => Piece::Output(bytes),
            3 => Piece::Errors(bytes),
            4 => Piece::Exit(i32::from_be_bytes(number()?)),
            kind => return Err(format!("a piece of an unknown kind, {kind}")),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_asked_for() {
        let (ubuntu, release) = find("ubuntu").unwrap();
        assert_eq!((ubuntu.title, release), ("Ubuntu", "26.04"));
        assert_eq!(find("ubuntu:24.04").unwrap().1, "24.04");
        assert_eq!(
            find("ubuntu:9").unwrap_err(),
            "no Ubuntu 9: there is 26.04, 24.04"
        );
        assert!(find("windows").is_err());
    }

    #[test]
    fn arch_is_another_projects_on_apple_silicon() {
        let (arch, _) = find("arch").unwrap();
        assert_eq!(arch.archive_for("x86_64"), None);
        let archive = arch.archive_for("aarch64").unwrap();
        assert_eq!(archive.title, "Arch Linux ARM");
        let others = DISTROS.iter().filter(|distro| distro.id != "arch");
        assert!(others.into_iter().all(|distro| distro.archive.is_none()));
    }

    #[test]
    fn names_are_host_names() {
        for good in ["ubuntu", "a", "dev-2"] {
            assert_eq!(check_name(good), Ok(()));
        }
        let long = "a".repeat(41);
        for bad in [
            "", "docker", "Ubuntu", "-a", "a-", "a.b", "../x", "a b", &long,
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_snapshot_is_the_name_of_a_folder() {
        for good in ["before-upgrade", "2026-12-24-1905", "docker"] {
            assert_eq!(check_snapshot_name(good), Ok(()));
        }
        for bad in ["", ".new", "..", "a/b", "Before", "-a"] {
            assert!(check_snapshot_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn some_of_a_disk_stays_free() {
        const GB: u64 = 1_000_000_000;
        assert_eq!(room(50 * GB, 100 * GB), 48 * GB);
        assert_eq!(room(5 * GB, 10 * GB), 4 * GB);
        assert_eq!(room(GB, 100 * GB), 0);
    }

    #[test]
    fn folders_can_be_read_only() {
        let share = Share::parse("~/Git:ro");
        assert_eq!((share.path.as_str(), share.read_only), ("~/Git", true));
        assert!(!Share::parse("/Volumes").read_only);
    }

    #[test]
    fn a_session_comes_out_as_it_went_in() {
        let size = Size {
            columns: 300,
            rows: 80,
        };
        let sent = [
            Piece::Input(b"ls\n".to_vec()),
            Piece::Resize(size),
            Piece::Output(vec![7; MAX_PIECE]),
            Piece::Errors(b"no".to_vec()),
            Piece::Input(Vec::new()),
            Piece::Exit(-1),
        ];
        let bytes: Vec<u8> = sent.iter().flat_map(Piece::encode).collect();
        let mut pieces = Pieces::default();
        let mut got = Vec::new();
        for part in bytes.chunks(1000) {
            pieces.push(part);
            while let Some(piece) = pieces.next_piece().unwrap() {
                got.push(piece);
            }
        }
        assert_eq!(got, sent);
        pieces.push(&[9, 0, 0, 0, 0]);
        assert!(pieces.next_piece().is_err());
        let mut large = Pieces::default();
        large.push(&[0, 1, 0, 0, 0]);
        assert!(large.next_piece().is_err());
    }
}
