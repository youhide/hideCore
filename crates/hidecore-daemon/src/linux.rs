//! The engine host on Linux: a box of the user's own namespaces with the
//! guest's base system and agent in it, in the VM's place (ADR 0028).

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use hidecore_core::boxed::{self, DOOR, Spec};
use hidecore_core::cgroups;
use hidecore_core::config::Config;
use hidecore_core::guest::{AGENT_PORT, BootConfig, BootShare};
use hidecore_core::kvm::{self, Lacks};
use hidecore_core::model::VmUsage;
use hidecore_core::open_files;
use hidecore_core::paths::Paths;
use hidecore_core::service::Manager;
use hidecore_platform::ipc::BlockingStream;
use hidecore_platform::log;
use rustix::process::{Resource, getgid, getrlimit, getuid};

use crate::desktop;
use crate::engine::{Backend, Machine};

/// What a machine is called in the log.
pub const HOST: &str = "engine";

const CGROUPS: &str = "/sys/fs/cgroup";
/// How long the box may take to have its agent listen.
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);
pub struct Host {
    spec: Spec,
    /// The guest's agent, which is the box's launcher too.
    launcher: PathBuf,
    /// The base system, packed.
    packed: PathBuf,
    console: PathBuf,
    lacking: Vec<String>,
    most_files: Option<u64>,
}

impl Host {
    /// The box for `config`, from the guest folder: the agent
    /// (`hidecore-guest`), the base system (`base.tar.gz`) and `pasta`, which
    /// may also be the computer's.
    pub fn new(config: &Config, paths: &Paths, guest: &Path, _memory: u64) -> io::Result<Self> {
        let guest = guest.canonicalize()?;
        let (launcher, packed) = (guest.join("hidecore-guest"), guest.join("base.tar.gz"));
        for file in [&launcher, &packed] {
            if !file.is_file() {
                return Err(io::Error::other(format!(
                    "no {}: build the guest (guest/README.md)",
                    file.display()
                )));
            }
        }
        let pasta = guest.join("pasta");
        let mut boot = BootConfig {
            hybrid: config.hybrid_folders(paths, |project| {
                log!("hybrid folders of {project}: not a folder, left out");
            }),
            trust: config.certificates.from_computer,
            ..BootConfig::default()
        };
        for path in &config.shares.paths {
            // The box sees the folder at the path as written, and binds
            // whatever it points to.
            let path = paths.expand(path);
            if path.is_dir() {
                boot.shares.push(BootShare {
                    tag: String::new(),
                    path: path.to_string_lossy().into_owned(),
                });
            }
        }
        let logs = paths.data_dir.join("logs");
        fs::create_dir_all(&logs)?;
        let cgroup = own_cgroup(&fs::read_to_string("/proc/self/cgroup")?)?;
        let cgroup = take(&cgroup)?;
        let lacking = cgroups::lacking(cgroup)?;
        if let Some(without) = cgroups::without(&lacking) {
            log!("{without}");
        }
        let most_files = getrlimit(Resource::Nofile).maximum;
        if let Some(few) = open_files::too_few(most_files) {
            log!("{few}");
        }
        let has = |name: &str| !lacking.iter().any(|one| one == name);
        // It would not start with a limit that nobody can keep it to.
        let (memory, cpus) = (config.vm.memory, config.vm.cpus);
        let (memory, cpus) = (
            memory.filter(|_| has("memory")),
            cpus.filter(|_| has("cpu")),
        );
        if (memory, cpus) != (config.vm.memory, config.vm.cpus) {
            log!("the limits of [vm] in config.toml that need those are left out");
        }
        Ok(Self {
            spec: Spec {
                base: paths.data_dir.join("guest").join(name(&packed)?),
                data: paths.data_dir.join("data"),
                run: paths.run_dir.join("box"),
                cgroup: cgroup.join(boxed::CGROUP),
                pasta: if pasta.is_file() {
                    pasta
                } else {
                    "pasta".into()
                },
                windows: config.desktop.windows.then(desktop::folder).flatten(),
                memory: memory.map(|size| size.0),
                cpus,
                ports: fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
                    .ok()
                    .and_then(|range| beside(&range)),
                boot: boot.to_kernel_args(),
                sealed: false,
            },
            launcher,
            packed,
            console: logs.join("console.log"),
            lacking,
            most_files,
        })
    }

    /// What Linux and Docker write down, for as long as the daemon runs: it could fill the disk.
    pub fn console(&self) -> impl Future<Output = ()> + use<> {
        let console = self.console.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                match log::keep_small(&console) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        log!("{}: {error}", console.display());
                    }
                    _ => {}
                }
            }
        }
    }

    /// Unpacks the base system unless that was done, and removes others: it has
    /// to belong to the user, and is some 230 MB.
    fn unpack(&self) -> io::Result<()> {
        let base = &self.spec.base;
        if base.is_dir() {
            return Ok(());
        }
        let begin = Instant::now();
        let folder = base.parent().expect("in the data folder");
        match fs::remove_dir_all(folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => fs::create_dir_all(folder)?,
        }
        // Whole or not at all.
        let partial = folder.join("partial");
        let packed = io::BufReader::new(fs::File::open(&self.packed)?);
        let mut packed = tar::Archive::new(flate2::read::GzDecoder::new(packed));
        packed.set_preserve_permissions(true);
        packed.unpack(&partial)?;
        fs::rename(&partial, base)?;
        log!(
            "unpacked the guest's system in {} ms",
            begin.elapsed().as_millis()
        );
        Ok(())
    }
}

/// The ports for the box, next to those in `range`, which the computer gives its
/// own connections: the text of the kernel's setting.
fn beside(range: &str) -> Option<(u16, u16)> {
    /// As many as a published port may have connections at once.
    const WANTED: u16 = 12_768;
    /// What is below it is for programs that people name a port for.
    const FIRST: u16 = 10_000;
    let mut ends = range.split_whitespace().map(str::parse::<u16>);
    let (first, last) = (ends.next()?.ok()?, ends.next()?.ok()?);
    if first >= FIRST + WANTED {
        return Some((first - WANTED, first - 1));
    }
    (u16::MAX - last >= WANTED).then(|| (last + 1, last + WANTED))
}

/// What the unpacked base system is called: another file is another name.
fn name(packed: &Path) -> io::Result<String> {
    let file = packed.metadata()?;
    let changed = file.modified()?.duration_since(UNIX_EPOCH);
    let changed = changed.map_or(0, |since| since.as_nanos());
    Ok(format!("base-{}-{changed}", file.len()))
}

/// The daemon's cgroup, from the text of `/proc/self/cgroup`.
fn own_cgroup(text: &str) -> io::Result<PathBuf> {
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .filter(|_| Path::new(CGROUPS).join("cgroup.controllers").exists())
        .ok_or_else(|| {
            io::Error::other("this system still uses version 1 of the kernel's cgroups")
        })?;
    // Started again in the same service.
    let path = path.strip_suffix("/daemon").unwrap_or(path);
    Ok(Path::new(CGROUPS).join(path))
}

/// Makes room for the box in the cgroup at `dir`: the daemon moves to a leaf,
/// for one with processes in it hands no controllers down.
fn take(dir: &Path) -> io::Result<&Path> {
    let taken = (|| {
        let leaf = dir.join("daemon");
        fs::create_dir_all(&leaf)?;
        fs::write(leaf.join("cgroup.procs"), "0")?;
        cgroups::hand_on(dir).map(|()| dir)
    })();
    taken.map_err(|error: io::Error| {
        io::Error::other(format!(
            "it has no cgroup of its own ({error}): {}",
            Manager::current().gives_cgroups()
        ))
    })
}

/// Where a box runs, and what can take away what it leaves.
#[derive(Clone)]
struct Place {
    launcher: PathBuf,
    data_dir: PathBuf,
    cgroup: PathBuf,
}

impl Place {
    /// Ends what is in the cgroup, and removes it with those below.
    fn clear(&self) -> io::Result<()> {
        cgroups::end(&self.cgroup)?;
        boxed::clear(&self.launcher, &self.data_dir, &self.cgroup)
    }
}

impl Host {
    fn place(&self) -> Place {
        Place {
            launcher: self.launcher.clone(),
            data_dir: self.spec.data.parent().expect("in hideCore's").to_owned(),
            cgroup: self.spec.cgroup.clone(),
        }
    }
}

/// Looks at this computer's `/dev/kvm`. `None`: it has none that works.
fn with_kvm<T>(look: impl FnOnce(kvm::Device) -> T) -> Option<T> {
    // A device may be there without the processor's help. This is only with it.
    if !Path::new("/sys/class/misc/kvm").exists() {
        return None;
    }
    let there = fs::metadata(kvm::DEVICE).ok()?;
    let mut acl = [0; 4096];
    let read = rustix::fs::getxattr(kvm::DEVICE, "system.posix_acl_access", &mut acl);
    Some(look(kvm::Device {
        owner: there.uid(),
        group: there.gid(),
        mode: there.mode(),
        acl: read.ok().map(|length| &acl[..length]),
    }))
}

impl Backend for Host {
    type Machine = Box;

    fn leave(&self) -> io::Result<()> {
        // What is left of the box has them too, and nobody can take them from above it.
        self.place().clear()?;
        let own = self.spec.cgroup.parent().expect("the daemon's");
        cgroups::take_back(own)
    }

    fn lacking(&self) -> Vec<String> {
        self.lacking.clone()
    }

    fn most_files(&self) -> Option<u64> {
        self.most_files
    }

    fn kvm_refuses(&self) -> bool {
        with_kvm(|device| !device.lets(getuid().as_raw(), getgid().as_raw())).unwrap_or(false)
    }

    fn lacks_kvm(&self) -> Option<Lacks> {
        match with_kvm(|device| device.lets_everybody()) {
            None => Some(Lacks::Device),
            Some(false) => Some(Lacks::Permission),
            Some(true) => None,
        }
    }

    fn boot(&self, _: &crate::engine::Waits) -> io::Result<Box> {
        self.unpack()?;
        let place = self.place();
        place.clear()?;
        fs::create_dir(&self.spec.cgroup)?;
        cgroups::limit(&self.spec.cgroup, self.spec.memory, self.spec.cpus)?;
        let door = self.spec.run.join(DOOR);
        match fs::remove_dir_all(&door) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        for folder in [&self.spec.data, &self.spec.run, &door] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)?;
        }
        if let Some(windows) = &self.spec.windows {
            fs::create_dir_all(windows)?;
        }
        let spec = serde_json::to_string(&self.spec).map_err(io::Error::other)?;
        // Of this start alone. It is made smaller while the box writes to it, so that has to append.
        fs::File::create(&self.console)?;
        let _ = fs::remove_file(log::before(&self.console));
        let console = fs::OpenOptions::new().append(true).open(&self.console)?;
        let launcher = Command::new(&self.launcher)
            .args(["box", &spec])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(console)
            .spawn()?;
        let machine = Box {
            launcher: Mutex::new(launcher),
            door,
            place,
        };
        let deadline = Instant::now() + BOOT_TIMEOUT;
        while !boxed::socket(&machine.door, AGENT_PORT).exists() {
            if !machine.running() {
                return Err(io::Error::other(boxed::why(&self.console)));
            }
            if Instant::now() >= deadline {
                machine.kill()?;
                return Err(io::Error::other("the box did not start in time"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(machine)
    }
}

/// A box that runs.
pub struct Box {
    launcher: Mutex<Child>,
    door: PathBuf,
    place: Place,
}

impl Machine for Box {
    fn connect(&self, port: u32) -> io::Result<BlockingStream> {
        BlockingStream::connect(boxed::socket(&self.door, port))
    }

    fn running(&self) -> bool {
        let mut launcher = self.launcher.lock().expect("never poisoned");
        matches!(launcher.try_wait(), Ok(None))
    }

    fn kill(&self) -> io::Result<()> {
        let mut launcher = self.launcher.lock().expect("never poisoned");
        launcher.kill()?;
        launcher.wait()?;
        self.place.clear()
    }

    fn pause(&self) -> io::Result<()> {
        cgroups::freeze(&self.place.cgroup, true)
    }

    fn resume(&self) -> io::Result<()> {
        cgroups::freeze(&self.place.cgroup, false)
    }

    fn usage(&self) -> Option<VmUsage> {
        cgroups::usage(&self.place.cgroup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemons_cgroup() {
        if !Path::new(CGROUPS).join("cgroup.controllers").exists() {
            return;
        }
        let service = "0::/user.slice/app.slice/hidecore.service";
        let path = own_cgroup(service).unwrap();
        assert!(path.ends_with("app.slice/hidecore.service"));
        assert_eq!(own_cgroup(&format!("{service}/daemon\n")).unwrap(), path);
        assert!(own_cgroup("1:cpu:/x\n").is_err());
    }

    #[test]
    fn docker_chooses_ports_the_computer_does_not() {
        assert_eq!(beside("32768\t60999\n"), Some((20_000, 32_767)));
        assert_eq!(beside("1024 50000"), Some((50_001, 62_768)));
        assert_eq!(beside("1024 65535"), None);
        assert_eq!(beside(""), None);
    }

    #[test]
    fn a_new_base_system_has_a_new_name() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("base.tar.gz");
        fs::write(&file, "one").unwrap();
        let one = name(&file).unwrap();
        assert_eq!(name(&file).unwrap(), one);
        fs::write(&file, "three").unwrap();
        assert_ne!(name(&file).unwrap(), one);
    }
}
