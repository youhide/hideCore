//! The engine host on Windows: a WSL distribution of hideCore's own with the box of
//! [ADR 0028](../../../docs/adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)
//! in it, as ADR 0033 has it. The distribution is `hidecore-wsl`'s; here is only what the
//! engine asks of it, and the way to the agent.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use hidecore_core::config::Config;
use hidecore_core::drives;
use hidecore_core::guest::{BootConfig, BootShare};
use hidecore_core::kvm::Lacks;
use hidecore_core::model::VmUsage;
use hidecore_core::paths::Paths;
use hidecore_core::wsl::{Ask, Folder, Place, Room};
use hidecore_platform::ipc::{self, BlockingStream};
use hidecore_platform::windows::vsock;
use hidecore_wsl::{Distribution, Held, Package, Wsl};
use tokio::net::TcpStream;
use tokio::runtime::Handle;

use crate::compact::{Copied, Disk, Kept};
use crate::engine::{Backend, Machine, Waits};

/// What a machine is called in the log.
pub const HOST: &str = "engine";

/// How long the way into the box may take. It took 2 ms where it was measured, and the
/// launcher says that it listens before anybody comes.
const CONNECTS: Duration = Duration::from_secs(5);

pub struct Host {
    distribution: Distribution,
    /// Where its disk is.
    folder: PathBuf,
    start: Ask,
    console: PathBuf,
    /// Whether the box has a `/dev/kvm`, since it started first.
    kvm: Mutex<Option<bool>>,
}

impl Host {
    /// The box for `config`, from the guest folder.
    pub fn new(config: &Config, paths: &Paths, guest: &Path, _memory: u64) -> io::Result<Self> {
        let logs = paths.data_dir.join("logs");
        fs::create_dir_all(&logs)?;
        let package = Package::in_folder(guest)?;
        Ok(Self {
            distribution: Distribution::new(Wsl::of_this_computer(), paths.wsl_dir(), package),
            start: start(config, paths),
            folder: paths.wsl_dir(),
            console: logs.join("console.log"),
            kvm: Mutex::default(),
        })
    }
}

/// The fast folders at their paths in the box. `missing` hears of the projects that are no
/// folders.
pub fn fast_folders(config: &Config, paths: &Paths, missing: impl Fn(&str)) -> Vec<String> {
    let folders = config.hybrid_folders(paths, missing);
    let folders = folders.iter();
    folders
        .filter_map(|folder| drives::into_box(folder))
        .collect()
}

/// What the box is started with.
fn start(config: &Config, paths: &Paths) -> Ask {
    let mut boot = BootConfig {
        hybrid: fast_folders(config, paths, |project| {
            log!("hybrid folders of {project}: not a folder, left out");
        }),
        trust: config.certificates.from_computer,
        ..BootConfig::default()
    };
    let mut shares = Vec::new();
    for path in &config.shares.paths {
        let path = paths.expand(path);
        if !path.is_dir() {
            continue;
        }
        let here = path.to_string_lossy().into_owned();
        let Some(there) = drives::into_box(&here) else {
            log!("the shared folder {here} is on no drive, left out");
            continue;
        };
        boot.shares.push(BootShare {
            tag: String::new(),
            path: there.clone(),
        });
        shares.push(Folder { here, there });
    }
    Ask::Start {
        shares,
        memory: config.vm.memory.map(|size| size.0),
        cpus: config.vm.cpus,
        boot: boot.to_kernel_args(),
    }
}

impl Backend for Host {
    type Machine = Held;

    fn disk(&self) -> Option<&dyn Disk> {
        Some(self)
    }

    fn boot(&self, waits: &Waits, ends: &AtomicBool) -> io::Result<Held> {
        let mut tell = |why: String| {
            log!("{why}");
            waits.send_replace(Some(why));
        };
        let held = self
            .distribution
            .start(&self.start, &self.console, &mut tell, ends)?;
        *self.kvm.lock().expect("never poisoned") = Some(held.kvm());
        Ok(held)
    }

    /// Windows takes a disk away from WSL that cannot grow any more.
    fn waits_for_room(&self) -> bool {
        true
    }

    fn lacks_kvm(&self) -> Option<Lacks> {
        let has = *self.kvm.lock().expect("never poisoned");
        has.is_some_and(|has| !has).then_some(Lacks::Wsl)
    }
}

impl Disk for Host {
    fn file(&self) -> PathBuf {
        self.distribution.disk()
    }

    fn can_compact(&self) -> io::Result<()> {
        self.distribution.can_compact()
    }

    fn room(&self) -> io::Result<Room> {
        self.distribution.room()
    }

    fn trim(&self, tell: &mut dyn FnMut(u64, u64) -> bool) -> io::Result<Option<Room>> {
        self.distribution.trim(tell)
    }

    fn look(&self) -> io::Result<Room> {
        self.distribution.look()
    }

    fn others(&self) -> io::Result<Vec<String>> {
        self.distribution.others()
    }

    fn new_copy(&self, folder: &Path, before: &Kept) -> io::Result<Copied> {
        self.distribution.new_copy(folder, before.clone())
    }

    fn copy(&self, to: &mut Copied, tell: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
        self.distribution.end()?;
        self.distribution.copy(to, tell)
    }

    fn compare(&self, copy: &Copied, tell: &mut dyn FnMut(u64, u64)) -> io::Result<usize> {
        self.distribution.compare(copy, tell)
    }

    fn compact(&self) -> io::Result<()> {
        self.distribution.compact()
    }

    fn copied(&self) -> io::Result<Option<Copied>> {
        hidecore_wsl::noted(&self.folder)
    }

    fn put_note_aside(&self) -> io::Result<PathBuf> {
        hidecore_wsl::put_note_aside(&self.folder)
    }

    fn note(&self, copied: &Copied) -> io::Result<()> {
        hidecore_wsl::note(&self.folder, copied)
    }

    fn forget(&self, copied: &Copied) -> io::Result<()> {
        if !hidecore_wsl::forget(&self.folder, copied)? {
            log!(
                "{} is not the copy that hideCore made, and stays",
                copied.file.display()
            );
        }
        Ok(())
    }
}

impl Machine for Held {
    fn connect(&self, port: u32) -> io::Result<BlockingStream> {
        let Place::Vsock { vm, ports } = self.place();
        let port = ports.iter().find(|(agent, _)| *agent == port);
        let port = port.ok_or_else(|| io::Error::other("no way to this port of the box"))?;
        carry(vsock::connect(vm, port.1, CONNECTS)?)
    }

    fn running(&self) -> bool {
        Held::running(self)
    }

    fn kill(&self) -> io::Result<()> {
        Held::kill(self)
    }

    fn pause(&self) -> io::Result<()> {
        Held::pause(self)
    }

    fn resume(&self) -> io::Result<()> {
        Held::resume(self)
    }

    fn mind_room(&self, free: u64) -> io::Result<u64> {
        Held::mind_room(self, free)
    }

    fn usage(&self) -> Option<VmUsage> {
        Held::usage(self)
    }
}

/// The other end of a pipe that carries what `stream` does: everything above takes the
/// daemon's connections for pipes.
fn carry(stream: std::net::TcpStream) -> io::Result<BlockingStream> {
    let runtime = Handle::current();
    let _inside = runtime.enter();
    stream.set_nonblocking(true)?;
    let stream = TcpStream::from_std(stream)?;
    let (near, far) = BlockingStream::pair()?;
    runtime.spawn(hidecore_stream::join(stream, ipc::adopt(far)?));
    Ok(near)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};

    use super::*;

    #[test]
    fn folders_have_a_path_on_each_side() {
        let home = tempfile::tempdir().expect("temporary folder");
        let shared = home.path().join("some code");
        fs::create_dir(&shared).expect("creates");
        let config = "[shares]\npaths = ['~/some code', '~/gone']\n";
        let config = Config::parse(config).expect("parses");
        let Ask::Start { shares, boot, .. } = start(&config, &Paths::for_home(home.path())) else {
            panic!("no start");
        };
        let [folder] = &shares[..] else {
            panic!("{shares:?}");
        };
        assert!(Path::new(&folder.here).is_dir());
        assert!(folder.there.starts_with("/mnt/"), "{}", folder.there);
        assert!(folder.there.ends_with("/some code"), "{}", folder.there);
        let boot = BootConfig::from_kernel_args(&boot);
        assert_eq!(boot.shares[0].path, folder.there);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_way_ends_by_itself() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let address = listener.local_addr().expect("bound");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut all = Vec::new();
            stream.read_to_end(&mut all).expect("reads");
            stream.write_all(&all).expect("writes");
        });
        let stream = std::net::TcpStream::connect(address).expect("connects");
        let mut stream = carry(stream).expect("carries");
        let text = vec![7; 300_000];
        let back = tokio::task::spawn_blocking(move || {
            stream.write_all(&text).expect("writes");
            stream.shutdown(Shutdown::Write).expect("ends");
            let mut all = Vec::new();
            stream.read_to_end(&mut all).expect("reads");
            all == text
        });
        assert!(back.await.expect("runs"));
        server.join().expect("runs");
    }
}
