//! Linux machines (ADR 0023): made, started, stopped and deleted, and a
//! program in one with its input and output.

use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::config::Config;
use hidecore_core::machine::{
    Choices, DISTROS, Machine, MachineJob, Measured, NewMachine, Progress, Session, Share,
    Snapshot, check_name, find,
};
use hidecore_core::machine::{STARTING, WRITING};
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::volumes::WITHOUT_DEVICES;
use hidecore_platform::ipc::BlockingStream as Socket;
use jiff::ZonedDateTime;

use crate::control::{Client, unexpected};
use crate::live;
use crate::show::Size;
use crate::work::{Part, Worker};

/// The machines there are. It does not start the VM.
pub fn list(client: &mut Client) -> io::Result<Vec<Machine>> {
    match client.ask(&ClientMessage::Machines)? {
        ServerMessage::Machines { machines } => Ok(machines),
        _ => Err(unexpected()),
    }
}

/// What to make a machine called `name` with. `distro` is `ubuntu` or
/// `ubuntu:24.04`; without it the name says it, or it is the first there is.
pub fn new(
    name: &str,
    distro: Option<&str>,
    choices: Choices,
    home: &Path,
) -> io::Result<NewMachine> {
    check_name(name).map_err(io::Error::other)?;
    let (distro, release) = match distro {
        Some(asked) => find(asked).map_err(io::Error::other)?,
        // One called as a distribution is of that one, or of none.
        None if DISTROS.iter().any(|distro| distro.id == name) => {
            find(name).map_err(io::Error::other)?
        }
        None => find("ubuntu").map_err(io::Error::other)?,
    };
    let user = home.file_name().unwrap_or_default().to_string_lossy();
    Ok(NewMachine {
        name: name.to_owned(),
        distro: distro.id.to_owned(),
        release: release.to_owned(),
        user: user.into_owned(),
        zone: zone(),
        choices,
    })
}

/// A name for a new machine that no other has: `ubuntu`, `ubuntu-2`.
pub fn free_name(distro: &str, snapshot: &live::Snapshot) -> String {
    let taken = |name: &str| {
        let mut machines = snapshot.machines.iter().map(|one| &one.name);
        let mut computers = snapshot.computers.iter().map(|one| &one.name);
        machines.any(|one| one == name) || computers.any(|one| one == name)
    };
    std::iter::once(distro.to_owned())
        .chain((2..).map(|number| format!("{distro}-{number}")))
        .find(|name| !taken(name))
        .expect("there is always one more number")
}

/// This computer's time zone.
fn zone() -> Option<String> {
    #[cfg(windows)]
    return hidecore_platform::windows::zone();
    #[cfg(not(windows))]
    zone_of(&std::fs::read_link("/etc/localtime").ok()?)
}

/// `America/Sao_Paulo`, from the file that `/etc/localtime` is a link to.
#[cfg(any(not(windows), test))]
fn zone_of(file: &Path) -> Option<String> {
    let (_, zone) = file.to_str()?.split_once("/zoneinfo/")?;
    Some(zone.to_owned())
}

/// A folder for a machine's own list, from `PATH` or `PATH:ro`: whole, as the
/// machine will have it at the same path.
pub fn share(text: &str, home: &Path) -> io::Result<Share> {
    let share = Share::parse(text);
    let path = match share.path.strip_prefix('~') {
        // Joined with nothing, a path gets a slash at its end.
        Some("" | "/") => home.to_owned(),
        Some(rest) if rest.starts_with(std::path::is_separator) => {
            home.join(rest.trim_start_matches(std::path::is_separator))
        }
        _ => PathBuf::from(&share.path),
    };
    let path = std::path::absolute(path)?;
    if !path.is_dir() {
        return Err(io::Error::other(format!("no folder {}", path.display())));
    }
    Ok(Share {
        path: path.to_string_lossy().into_owned(),
        ..share
    })
}

/// Makes a machine and tells how it goes. Ending the connection gives it up:
/// see [`Client::stopper`].
pub fn create(
    client: &mut Client,
    machine: NewMachine,
    tell: impl FnMut(Progress),
) -> io::Result<()> {
    client.follow(&ClientMessage::NewMachine { machine }, tell)
}

/// Does something that takes a while with a machine that is there, such as a snapshot. It
/// tells how it goes, and is given up, as [`create`].
pub fn work(client: &mut Client, job: MachineJob, tell: impl FnMut(Progress)) -> io::Result<()> {
    is_new(client)?;
    client.follow(&ClientMessage::MachineJob { job }, tell)
}

/// [`work`] for a [`Worker`], whose stop gives it up: the machine is then as it was.
pub fn at_work(control: &Path, job: MachineJob, worker: &Worker) -> io::Result<()> {
    follow_at_work(control, &ClientMessage::MachineJob { job }, worker)
}

/// Has the daemon do what takes a while, and a [`Worker`] show how it goes.
pub(crate) fn follow_at_work(
    control: &Path,
    message: &ClientMessage,
    worker: &Worker,
) -> io::Result<()> {
    let client = Client::connect(control)?;
    let mut client = client.ok_or_else(|| io::Error::other("hideCore is not running"))?;
    worker.hold(client.stopper()?)?;
    let (mut is_written, mut is_done) = (false, false);
    is_new(&client)?;
    let ended = client.follow(message, |progress| match progress {
        Progress::Step { text } => {
            // What is off only for the copy starts before that is written, and it can be given
            // up until then.
            is_written |= text == WRITING;
            is_done |= is_written && text.starts_with(STARTING);
            // This is to be read when all is over, too.
            if text.ends_with(WITHOUT_DEVICES) {
                worker.say(&*text);
            }
            worker.step(text);
        }
        Progress::Bytes { done, total } => worker.part(Part::Bytes { done, total }),
        Progress::Doing { text, done, total } => {
            worker.step(text);
            worker.part(Part::Items { done, total });
        }
        Progress::Done | Progress::Failed { .. } => {}
    });
    // A stop came too late for it: only what was off for it was yet to start again.
    if is_done && worker.is_stopped() {
        return Ok(());
    }
    ended
}

/// What a copy of a machine's files takes, and what there is. Starts the VM.
pub fn measure(client: &mut Client, name: &str) -> io::Result<Measured> {
    is_new(client)?;
    let name = name.to_owned();
    match client.ask(&ClientMessage::MeasureMachine { name })? {
        ServerMessage::Measured(measured) => Ok(measured),
        _ => Err(unexpected()),
    }
}

/// Deletes a snapshot of a machine.
pub fn forget(client: &mut Client, name: &str, snapshot: &str) -> io::Result<()> {
    is_new(client)?;
    let (name, snapshot) = (name.to_owned(), snapshot.to_owned());
    client.done(&ClientMessage::ForgetSnapshot { name, snapshot })
}

/// Fails for a daemon from before an update, which knows nothing of snapshots.
pub(crate) fn is_new(client: &Client) -> io::Result<()> {
    Client::outdated(client.version()).map_or(Ok(()), Err)
}

/// A name for a snapshot of now that none of `snapshots` has: the date and the time here.
pub fn snapshot_name(snapshots: &[Snapshot]) -> String {
    let now = ZonedDateTime::now().strftime("%Y-%m-%d-%H%M").to_string();
    let taken = |name: &str| snapshots.iter().any(|one| one.name == name);
    std::iter::once(now.clone())
        .chain((2..).map(|number| format!("{now}-{number}")))
        .find(|name| !taken(name))
        .expect("there is always one more number")
}

/// This computer's folders that a machine sees: its own list, or that of the settings.
pub fn folders(machine: &Machine, config: &Config, home: &Path) -> Vec<String> {
    if let Some(own) = &machine.choices.shares {
        return own.iter().map(|share| share.path.clone()).collect();
    }
    let shares = config.machines.shares.iter();
    let shares = shares.filter_map(|text| share(text, home).ok());
    shares.map(|share| share.path).collect()
}

/// That a snapshot is without these folders, for who takes one.
pub fn not_in_it(folders: &[String]) -> Option<String> {
    let names = match folders {
        [] => return None,
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    Some(format!(
        "This computer's folders that it sees are not in a snapshot: {names}."
    ))
}

/// What a machine that is only cloned while it runs is like, once it is back.
pub const AS_IF_THE_POWER_HAD_GONE: &str = "It stands still while its files are cloned, for some \
                                            seconds if there are very many. In the snapshot it is \
                                            as if the power had gone just then: a machine that \
                                            is off is the surest.";

/// Why it has to be off where the disk cannot clone.
pub const HAS_TO_BE_OFF: &str = "It has to be off while its files are copied. It is shut down for \
                                 that and started again after: what runs in it now ends.";

/// What is said while [`Status::machines_trouble`](hidecore_core::model::Status) is there.
pub fn missing(trouble: &str) -> String {
    format!("Some Linux machines may be missing: {trouble}.")
}

/// What it takes to copy a machine as it is now: its size, and the room there is for that.
/// One that is to move to the machines' disk first goes there with all it has.
pub fn as_it_is(measured: &Measured) -> (u64, u64) {
    let Measured { size, room, moves } = *measured;
    moves.map_or((size, room), |moves| (moves.size, moves.room))
}

/// The same for a second machine from a snapshot of `size` bytes, which goes to the machines' disk
/// by itself.
pub fn from_a_snapshot(measured: &Measured, size: u64) -> (u64, u64) {
    (
        size,
        measured.moves.map_or(measured.room, |moves| moves.room),
    )
}

/// What the copy of a machine as it is now takes, for the user.
pub fn takes(measured: &Measured) -> String {
    let (size, room) = as_it_is(measured);
    let (size, room) = (Size(size), Size(room));
    if measured.moves.is_some() {
        return format!(
            "This once, all its files move to the disk for machines first: {size}, and there is \
             {room} for them. From then on a snapshot takes a moment."
        );
    }
    format!("A copy of its files takes {size}. The disk has {room} for it.")
}

/// What two machines have in common after a copy.
pub const THE_SAME_IN_BOTH: &str = "It has a name, an address, a machine ID and SSH host keys of \
                                    its own. What hideCore cannot know is the same in both: your \
                                    SSH keys and tokens, a VPN's identity, the name of a member \
                                    of a cluster.";

/// What the sizes of snapshots say.
pub const SIZES: &str = "Each size is what its files add up to. Where the disk can share them \
                         with the machine's, it takes less.";

pub fn start(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::StartMachine { name })
}

pub fn stop(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::StopMachine { name })
}

/// Changes what was chosen for a machine.
pub fn choose(client: &mut Client, name: &str, choices: Choices) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::SetMachine { name, choices })
}

/// Whether this computer lets hideCore make machines. On Linux it has to set user
/// IDs aside for them first (ADR 0031).
pub fn are_allowed() -> bool {
    #[cfg(target_os = "linux")]
    return hidecore_core::paths::Paths::current().is_some_and(|paths| {
        let user = rustix::process::getuid().as_raw();
        hidecore_core::subids::has_machines(Path::new("/etc"), user, &paths.data_dir)
    });
    #[cfg(not(target_os = "linux"))]
    true
}

/// What allowing them on Linux means, for who is asked.
pub const ALLOW: &str = "Each machine gets user IDs of its own, so that what breaks out of one \
                         is nobody on this computer. Setting them aside asks for your password, \
                         this once. Then the engine starts again: containers that run now stop, \
                         and those with a restart policy come back.";

/// What runs a command on this computer, in a machine. Both names are in every one.
pub const ON_THIS_COMPUTER: &str = if cfg!(target_os = "macos") {
    "mac"
} else {
    "host-exec"
};

/// What it means that a machine has folders of this computer.
pub const FOLDERS: &str = if cfg!(target_os = "linux") {
    "In one it can write to, a program in it can change what runs on this computer, such as your \
     shell's settings. With a folder, its user is you on this computer, too: what breaks out of \
     such a machine can do what you can. Without any, it is nobody here."
} else {
    "In one it can write to, a program in it can change what runs on this computer, such as your \
     shell's settings."
};

/// What it means that a machine's programs may run commands here.
pub const COMMANDS: &str = "A program in it that can run commands on this computer is a program \
                            on this computer: it can do all that you can. So can a \
                            privileged container.";

/// Whether the programs in a machine may run commands here, as the user.
pub fn allow_commands(client: &mut Client, name: &str, on: bool) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::AllowCommands { name, on })
}

pub fn delete(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::DeleteMachine { name })
}

/// Starts a program in a machine, and the machine first if it does not run.
/// Returns the stream of its pieces, and what of it already came.
pub fn begin(mut client: Client, session: Session) -> io::Result<(Socket, Vec<u8>)> {
    // An older one would not see that it is for root, and run it as the user.
    if session.root
        && let Some(error) = Client::outdated(client.version())
    {
        return Err(error);
    }
    client.done(&ClientMessage::Session { session })?;
    let early = client.take_early();
    Ok((client.stream, early))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hidecore_core::machine::Move;

    use super::*;

    #[test]
    fn a_new_machine_from_little() {
        let home = Path::new("/Users/ana");
        let made = |name, distro| new(name, distro, Choices::default(), home);
        let machine = made("ubuntu", None).unwrap();
        assert_eq!((&*machine.distro, &*machine.user), ("ubuntu", "ana"));
        let machine = made("work", Some("ubuntu:24.04")).unwrap();
        assert_eq!((&*machine.name, &*machine.release), ("work", "24.04"));
        assert_eq!(made("work", None).unwrap().distro, "ubuntu");
        let alpine = made("alpine", None).unwrap();
        assert_eq!((&*alpine.distro, &*alpine.release), ("alpine", "3.25"));
        // Never another in its place, where there are none of it.
        let arch = made("arch", None);
        assert!(arch.is_ok_and(|arch| arch.distro == "arch") || cfg!(target_arch = "aarch64"));
        assert!(made("Work", None).is_err());
        assert!(made("work", Some("beos")).is_err());
    }

    #[test]
    fn a_machine_that_is_to_move_needs_room_for_all_of_it_on_the_other_disk() {
        const GB: u64 = 1_000_000_000;
        let mut measured = Measured {
            size: 2 * GB,
            room: 9 * GB,
            moves: None,
        };
        assert_eq!(as_it_is(&measured), (2 * GB, 9 * GB));
        assert_eq!(from_a_snapshot(&measured, GB), (GB, 9 * GB));
        assert!(!takes(&measured).contains("move"));
        // With its snapshots it is larger.
        measured.moves = Some(Move {
            size: 5 * GB,
            room: 60 * GB,
        });
        assert_eq!(as_it_is(&measured), (5 * GB, 60 * GB));
        // One made of a snapshot leaves the machine where it is.
        assert_eq!(from_a_snapshot(&measured, GB), (GB, 60 * GB));
        let said = takes(&measured);
        assert!(
            said.contains("This once") && said.contains("5.0 GB"),
            "{said}"
        );
    }

    #[test]
    fn a_snapshot_is_called_after_the_time() {
        let mut snapshots = Vec::new();
        let mut take = |name: String| {
            snapshots.push(Snapshot {
                name,
                at: 0,
                size: 0,
            });
            snapshots.clone()
        };
        let first = snapshot_name(&[]);
        assert_eq!(hidecore_core::machine::check_snapshot_name(&first), Ok(()));
        let taken = take(first.clone());
        let second = snapshot_name(&taken);
        // The minute may have ended between the two.
        assert!(second == format!("{first}-2") || !second.starts_with(&first));
        assert_ne!(second, first);
    }

    #[test]
    fn the_folders_that_are_not_in_a_snapshot() {
        let said = |names: &[&str]| {
            not_in_it(
                &names
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(said(&[]), None);
        assert!(said(&["/a"]).unwrap().ends_with("snapshot: /a."));
        assert!(
            said(&["/a", "/b", "/c"])
                .unwrap()
                .ends_with(": /a, /b and /c.")
        );
    }

    #[test]
    fn zones_of_both_systems() {
        let zone = |file: &str| zone_of(Path::new(file));
        let mac = zone("/var/db/timezone/zoneinfo/America/Sao_Paulo");
        assert_eq!(mac.as_deref(), Some("America/Sao_Paulo"));
        assert_eq!(zone("/usr/share/zoneinfo/UTC").as_deref(), Some("UTC"));
        assert_eq!(zone("/etc/other"), None);
    }

    #[test]
    fn shares_are_whole_paths() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("Git")).unwrap();
        let got = share("~/Git:ro", home.path()).unwrap();
        assert_eq!(got.path, home.path().join("Git").to_str().unwrap());
        assert!(got.read_only);
        assert!(share("~/Nothing", home.path()).is_err());
        let whole = share("~", home.path()).unwrap();
        assert_eq!(whole.path, home.path().to_str().unwrap());
    }

    #[test]
    fn a_name_nobody_has() {
        let mut known = live::Snapshot::default();
        assert_eq!(free_name("ubuntu", &known), "ubuntu");
        for expected in ["alpine", "alpine-2", "alpine-3"] {
            let name = free_name("alpine", &known);
            assert_eq!(name, expected);
            Arc::make_mut(&mut known.machines).push(Machine {
                name,
                distro: "alpine".into(),
                release: "3.25".into(),
                running: false,
                ports: Vec::new(),
                shells: 0,
                windows: 0,
                left: Vec::new(),
                rest: Default::default(),
                choices: Choices::default(),
                ssh: Default::default(),
                commands: false,
                snapshots: Vec::new(),
                clones: false,
            });
        }
    }
}
