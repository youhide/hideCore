use std::ops::RangeInclusive;
use std::os::fd::{BorrowedFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{AllocAnyThread, sel};
use objc2_foundation::{NSArray, NSError, NSFileHandle, NSString, NSURL};
use objc2_virtualization::{
    VZDirectorySharingDeviceConfiguration, VZDiskImageCachingMode,
    VZDiskImageStorageDeviceAttachment, VZDiskImageSynchronizationMode,
    VZFileHandleSerialPortAttachment, VZLinuxBootLoader, VZLinuxRosettaAvailability,
    VZLinuxRosettaDirectoryShare, VZNATNetworkDeviceAttachment, VZSharedDirectory,
    VZSingleDirectoryShare, VZStorageDeviceConfiguration, VZVirtioBlockDeviceConfiguration,
    VZVirtioConsoleDeviceSerialPortConfiguration, VZVirtioEntropyDeviceConfiguration,
    VZVirtioFileSystemDeviceConfiguration, VZVirtioNetworkDeviceConfiguration,
    VZVirtioSocketConnection, VZVirtioSocketDevice, VZVirtioSocketDeviceConfiguration,
    VZVirtioTraditionalMemoryBalloonDevice, VZVirtioTraditionalMemoryBalloonDeviceConfiguration,
    VZVirtualMachine, VZVirtualMachineConfiguration, VZVirtualMachineState,
};

/// What to boot, and with which devices.
#[derive(Clone, Debug)]
pub struct VmSpec {
    pub kernel: PathBuf,
    /// Booting from a disk (the base image) needs none.
    pub initramfs: Option<PathBuf>,
    pub command_line: String,
    pub cpus: usize,
    /// Bytes. The most the guest may use; the balloon gives some back.
    pub memory: u64,
    /// The guest's console (`hvc0`) is written to this file.
    pub console_log: PathBuf,
    pub shares: Vec<Share>,
    pub disks: Vec<Disk>,
    /// Outbound network through Virtualization.framework's NAT.
    pub network: bool,
    /// Shares Rosetta under this virtio-fs tag; see [`rosetta`].
    pub rosetta: Option<String>,
}

/// Whether this Mac can run x86_64 Linux programs through Rosetta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rosetta {
    /// Intel Macs, and Macs where Apple no longer offers it.
    NotSupported,
    /// Apple silicon without Rosetta yet: `softwareupdate --install-rosetta`.
    NotInstalled,
    Installed,
}

/// What [`VmSpec::rosetta`] can count on, on this Mac.
pub fn rosetta() -> Rosetta {
    // Intel Macs do not have the class at all: asking it would abort.
    if objc2::runtime::AnyClass::get(c"VZLinuxRosettaDirectoryShare").is_none() {
        return Rosetta::NotSupported;
    }
    match unsafe { VZLinuxRosettaDirectoryShare::availability() } {
        VZLinuxRosettaAvailability::Installed => Rosetta::Installed,
        VZLinuxRosettaAvailability::NotInstalled => Rosetta::NotInstalled,
        _ => Rosetta::NotSupported,
    }
}

/// A host folder the guest mounts with virtio-fs under `tag`.
#[derive(Clone, Debug)]
pub struct Share {
    pub tag: String,
    pub path: PathBuf,
    pub read_only: bool,
}

/// A raw disk image, seen by the guest as `/dev/vda`, `/dev/vdb`…
#[derive(Clone, Debug)]
pub struct Disk {
    pub path: PathBuf,
    pub read_only: bool,
    pub sync: DiskSync,
}

/// What a flush in the guest (`fsync`) does to the image on the Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskSync {
    /// `F_FULLFSYNC`: the data is on the drive's medium, safe from a power
    /// cut. Slow: each one waits for the drive to empty its cache.
    Full,
    /// `fsync`: the data is in the drive, safe from macOS crashing but not
    /// from a power cut.
    Fsync,
    /// Nothing: the data reaches the drive when macOS writes it back.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmState {
    Stopped,
    Running,
    Paused,
    Error,
    Starting,
    Pausing,
    Resuming,
    Stopping,
    Saving,
    Restoring,
    Other,
}

/// Lets a framework object cross into the VM's queue. Sound because the
/// object is only ever touched from that one serial queue.
struct OnQueue<T>(T);
unsafe impl<T> Send for OnQueue<T> {}

/// A running (or stopped) Linux VM.
pub struct Vm {
    queue: DispatchRetained<DispatchQueue>,
    vm: OnQueue<Retained<VZVirtualMachine>>,
    /// Whether the configuration allows saving the VM's state, or why not.
    savable: Result<()>,
}

// Every use of `vm` goes through `queue`.
unsafe impl Send for Vm {}
unsafe impl Sync for Vm {}

pub type Result<T> = std::result::Result<T, String>;

impl Vm {
    /// Whether this Mac can run VMs at all.
    pub fn is_supported() -> bool {
        unsafe { VZVirtualMachine::isSupported() }
    }

    /// Builds and validates the configuration, and creates the VM (stopped).
    pub fn new(spec: &VmSpec) -> Result<Self> {
        let config = guarded(|| configuration(spec))??;
        // Saving exists only on Apple silicon (macOS 14+): elsewhere the
        // framework does not even have the method.
        let savable = if config.respondsToSelector(sel!(validateSaveRestoreSupportWithError:)) {
            guarded(|| unsafe { config.validateSaveRestoreSupportWithError() })?
                .map_err(|e| describe(Retained::as_ptr(&e).cast_mut()))
        } else {
            Err("this Mac cannot save a VM's state".to_owned())
        };
        let queue = DispatchQueue::new("dev.hidecore.vm", None);
        let config = OnQueue(config);
        let (send, receive) = mpsc::channel();
        let queue_ref = OnQueue(queue.clone());
        queue.exec_sync(move || {
            let config = config;
            let queue_ref = queue_ref;
            let vm = guarded(|| unsafe {
                VZVirtualMachine::initWithConfiguration_queue(
                    VZVirtualMachine::alloc(),
                    &config.0,
                    &queue_ref.0,
                )
            });
            let _ = send.send(vm.map(OnQueue));
        });
        let vm = receive.recv().map_err(|_| "the VM queue went away")??;
        Ok(Self { queue, vm, savable })
    }

    pub fn state(&self) -> Result<VmState> {
        self.on_queue(|vm| state(unsafe { vm.state() }))
    }

    pub fn start(&self) -> Result<()> {
        self.completion(|vm, done| unsafe { vm.startWithCompletionHandler(done) })
    }

    pub fn pause(&self) -> Result<()> {
        self.completion(|vm, done| unsafe { vm.pauseWithCompletionHandler(done) })
    }

    pub fn resume(&self) -> Result<()> {
        self.completion(|vm, done| unsafe { vm.resumeWithCompletionHandler(done) })
    }

    /// Stops at once, as pulling the plug. Ask the guest to power off first.
    pub fn stop(&self) -> Result<()> {
        self.completion(|vm, done| unsafe { vm.stopWithCompletionHandler(done) })
    }

    /// Whether the VM's state can be saved to a file (macOS 14+), or why not.
    pub fn savable(&self) -> Result<()> {
        self.savable.clone()
    }

    /// Saves the paused VM's whole state, memory included, to `path`. The
    /// VM stays paused; stop it to free its memory.
    pub fn save_state(&self, path: &Path) -> Result<()> {
        self.savable()?;
        let file = OnQueue(url(path));
        self.completion(move |vm, done| {
            let file = file;
            unsafe { vm.saveMachineStateToURL_completionHandler(&file.0, done) }
        })
    }

    /// Restores a stopped VM from a file `save_state` wrote, on this Mac and
    /// with the same configuration. The VM comes back paused.
    pub fn restore_state(&self, path: &Path) -> Result<()> {
        self.savable()?;
        let file = OnQueue(url(path));
        self.completion(move |vm, done| {
            let file = file;
            unsafe { vm.restoreMachineStateFromURL_completionHandler(&file.0, done) }
        })
    }

    /// Waits until the VM reaches `wanted`, for at most `timeout`.
    pub fn wait_for(&self, wanted: VmState, timeout: Duration) -> Result<()> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let now = self.state()?;
            if now == wanted {
                return Ok(());
            }
            if std::time::Instant::now() > deadline {
                return Err(format!("the VM is {now:?}, not {wanted:?}"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Opens a vsock connection to `port` in the guest.
    pub fn connect(&self, port: u32) -> Result<UnixStream> {
        let (send, receive) = mpsc::channel::<Result<OwnedFd>>();
        self.on_queue(move |vm| {
            let devices = unsafe { vm.socketDevices() };
            let Some(device) = devices
                .firstObject()
                .and_then(|device| device.downcast::<VZVirtioSocketDevice>().ok())
            else {
                let _ = send.send(Err("the VM has no vsock device".into()));
                return;
            };
            let handler = RcBlock::new(
                move |connection: *mut VZVirtioSocketConnection, error: *mut NSError| {
                    let result = if let Some(connection) = unsafe { connection.as_ref() } {
                        // The connection closes its descriptor when it goes
                        // away: keep a duplicate.
                        let fd = unsafe { connection.fileDescriptor() };
                        unsafe { BorrowedFd::borrow_raw(fd) }
                            .try_clone_to_owned()
                            .map_err(|e| e.to_string())
                    } else {
                        Err(describe(error))
                    };
                    let _ = send.send(result);
                },
            );
            unsafe { device.connectToPort_completionHandler(port, &handler) };
        })?;
        // A guest that broke never answers, and nothing says that of a VM that was stopped since.
        let fd = loop {
            match receive.recv_timeout(Duration::from_secs(1)) {
                Ok(fd) => break fd?,
                Err(RecvTimeoutError::Timeout) => match self.state()? {
                    VmState::Stopped | VmState::Error => return Err("the VM is off".into()),
                    _ => {}
                },
                Err(RecvTimeoutError::Disconnected) => return Err("the VM queue went away".into()),
            }
        };
        Ok(UnixStream::from(fd))
    }

    /// Asks the guest to give memory back until it holds `bytes`.
    pub fn set_memory_target(&self, bytes: u64) -> Result<()> {
        self.on_queue(move |vm| {
            let balloon = unsafe { vm.memoryBalloonDevices() }
                .firstObject()
                .and_then(|device| {
                    device
                        .downcast::<VZVirtioTraditionalMemoryBalloonDevice>()
                        .ok()
                })
                .ok_or("the VM has no memory balloon")?;
            unsafe { balloon.setTargetVirtualMachineMemorySize(bytes) };
            Ok(())
        })?
    }

    /// Runs `work` on the VM's queue and returns its result. Every call into
    /// the framework goes through here (or `guarded` directly).
    fn on_queue<R: Send + 'static>(
        &self,
        work: impl FnOnce(&VZVirtualMachine) -> R + Send + 'static,
    ) -> Result<R> {
        let vm = OnQueue(self.vm.0.clone());
        let (send, receive) = mpsc::channel();
        let work = OnQueue(work);
        self.queue.exec_async(move || {
            let (vm, work) = (vm, work);
            let _ = send.send(guarded(|| (work.0)(&vm.0)));
        });
        receive
            .recv()
            .map_err(|_| "the VM queue went away".to_owned())?
    }

    /// Calls a framework method that reports through a completion handler,
    /// and waits for it.
    fn completion(
        &self,
        call: impl FnOnce(&VZVirtualMachine, &block2::DynBlock<dyn Fn(*mut NSError)>) + Send + 'static,
    ) -> Result<()> {
        let (send, receive) = mpsc::channel::<Result<()>>();
        self.on_queue(move |vm| {
            let handler = RcBlock::new(move |error: *mut NSError| {
                let _ = send.send(if error.is_null() {
                    Ok(())
                } else {
                    Err(describe(error))
                });
            });
            call(vm, &handler);
        })?;
        receive
            .recv()
            .map_err(|_| "the VM queue went away".to_owned())?
    }
}

/// The processors and the bytes of memory that this Mac lets a VM have.
pub fn limits() -> (RangeInclusive<usize>, RangeInclusive<u64>) {
    type Limits = VZVirtualMachineConfiguration;
    // SAFETY: class methods without arguments, that only answer a number.
    unsafe {
        (
            Limits::minimumAllowedCPUCount()..=Limits::maximumAllowedCPUCount(),
            Limits::minimumAllowedMemorySize()..=Limits::maximumAllowedMemorySize(),
        )
    }
}

fn configuration(spec: &VmSpec) -> Result<Retained<VZVirtualMachineConfiguration>> {
    unsafe {
        let loader =
            VZLinuxBootLoader::initWithKernelURL(VZLinuxBootLoader::alloc(), &url(&spec.kernel));
        if let Some(initramfs) = &spec.initramfs {
            loader.setInitialRamdiskURL(Some(&url(initramfs)));
        }
        loader.setCommandLine(&NSString::from_str(&spec.command_line));

        let config = VZVirtualMachineConfiguration::new();
        config.setBootLoader(Some(&loader.into_super()));
        config.setCPUCount(spec.cpus);
        config.setMemorySize(spec.memory);

        // Not by the framework itself, whose file would grow for as long as the VM runs.
        let log = crate::console::socket(&spec.console_log)
            .map_err(|e| format!("{}: {e}", spec.console_log.display()))?;
        let console = VZVirtioConsoleDeviceSerialPortConfiguration::new();
        console.setAttachment(Some(&through(log)));
        config.setSerialPorts(&NSArray::from_retained_slice(&[console.into_super()]));

        config.setEntropyDevices(&NSArray::from_retained_slice(&[
            VZVirtioEntropyDeviceConfiguration::new().into_super(),
        ]));
        config.setMemoryBalloonDevices(&NSArray::from_retained_slice(&[
            VZVirtioTraditionalMemoryBalloonDeviceConfiguration::new().into_super(),
        ]));
        config.setSocketDevices(&NSArray::from_retained_slice(&[
            VZVirtioSocketDeviceConfiguration::new().into_super(),
        ]));

        if spec.network {
            let network = VZVirtioNetworkDeviceConfiguration::new();
            network.setAttachment(Some(&VZNATNetworkDeviceAttachment::new().into_super()));
            config.setNetworkDevices(&NSArray::from_retained_slice(&[network.into_super()]));
        }

        let mut shares = Vec::new();
        for share in &spec.shares {
            shares.push(shared(share));
        }
        if let Some(tag) = &spec.rosetta {
            let rosetta =
                VZLinuxRosettaDirectoryShare::initWithError(VZLinuxRosettaDirectoryShare::alloc())
                    .map_err(|error| format!("Rosetta: {}", error.localizedDescription()))?;
            let device = VZVirtioFileSystemDeviceConfiguration::initWithTag(
                VZVirtioFileSystemDeviceConfiguration::alloc(),
                &NSString::from_str(tag),
            );
            device.setShare(Some(&rosetta.into_super()));
            shares.push(device.into_super());
        }
        config.setDirectorySharingDevices(&NSArray::from_retained_slice(&shares));

        let mut disks = Vec::new();
        for disk in &spec.disks {
            disks.push(drive(disk)?);
        }
        config.setStorageDevices(&NSArray::from_retained_slice(&disks));

        config.validateWithError().map_err(|e| {
            format!(
                "invalid VM configuration: {}",
                describe(Retained::as_ptr(&e).cast_mut())
            )
        })?;
        Ok(config)
    }
}

/// What a serial port says goes into `stream`, and what comes out of that to the port.
fn through(stream: UnixStream) -> Retained<VZFileHandleSerialPortAttachment> {
    // It closes the descriptor, which is its own from here on.
    let file = NSFileHandle::initWithFileDescriptor_closeOnDealloc(
        NSFileHandle::alloc(),
        stream.into_raw_fd(),
        true,
    );
    // SAFETY: the file is open for both, and the attachment holds it.
    unsafe {
        VZFileHandleSerialPortAttachment::initWithFileHandleForReading_fileHandleForWriting(
            VZFileHandleSerialPortAttachment::alloc(),
            Some(&file),
            Some(&file),
        )
    }
}

/// The device that shows a folder of the Mac to the guest.
fn shared(share: &Share) -> Retained<VZDirectorySharingDeviceConfiguration> {
    // SAFETY: objects made here, of the types that the framework asks for.
    unsafe {
        let directory = VZSharedDirectory::initWithURL_readOnly(
            VZSharedDirectory::alloc(),
            &url(&share.path),
            share.read_only,
        );
        let single =
            VZSingleDirectoryShare::initWithDirectory(VZSingleDirectoryShare::alloc(), &directory);
        let device = VZVirtioFileSystemDeviceConfiguration::initWithTag(
            VZVirtioFileSystemDeviceConfiguration::alloc(),
            &NSString::from_str(&share.tag),
        );
        device.setShare(Some(&single.into_super()));
        device.into_super()
    }
}

/// The device for a disk image.
fn drive(disk: &Disk) -> Result<Retained<VZStorageDeviceConfiguration>> {
    // SAFETY: objects made here, of the types that the framework asks for.
    unsafe {
        let attachment = VZDiskImageStorageDeviceAttachment::initWithURL_readOnly_cachingMode_synchronizationMode_error(
            VZDiskImageStorageDeviceAttachment::alloc(),
            &url(&disk.path),
            disk.read_only,
            VZDiskImageCachingMode::Automatic,
            match disk.sync {
                DiskSync::Full => VZDiskImageSynchronizationMode::Full,
                DiskSync::Fsync => VZDiskImageSynchronizationMode::Fsync,
                DiskSync::None => VZDiskImageSynchronizationMode::None,
            },
        )
        .map_err(|e| format!("{}: {}", disk.path.display(), describe(Retained::as_ptr(&e).cast_mut())))?;
        let device = VZVirtioBlockDeviceConfiguration::initWithAttachment(
            VZVirtioBlockDeviceConfiguration::alloc(),
            &attachment.into_super(),
        );
        Ok(device.into_super())
    }
}

/// Runs framework code, turning an Objective-C exception into an error.
/// Virtualization.framework raises them for misuse and for what a host does
/// not support; uncaught, they would abort the whole process.
fn guarded<R>(work: impl FnOnce() -> R) -> Result<R> {
    objc2::exception::catch(AssertUnwindSafe(work)).map_err(|exception| match exception {
        Some(exception) => format!("Virtualization.framework: {exception}"),
        None => "Virtualization.framework raised an exception".to_owned(),
    })
}

fn url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

fn describe(error: *mut NSError) -> String {
    match unsafe { error.as_ref() } {
        Some(error) => error.localizedDescription().to_string(),
        None => "unknown error".into(),
    }
}

fn state(state: VZVirtualMachineState) -> VmState {
    match state {
        VZVirtualMachineState::Stopped => VmState::Stopped,
        VZVirtualMachineState::Running => VmState::Running,
        VZVirtualMachineState::Paused => VmState::Paused,
        VZVirtualMachineState::Error => VmState::Error,
        VZVirtualMachineState::Starting => VmState::Starting,
        VZVirtualMachineState::Pausing => VmState::Pausing,
        VZVirtualMachineState::Resuming => VmState::Resuming,
        VZVirtualMachineState::Stopping => VmState::Stopping,
        VZVirtualMachineState::Saving => VmState::Saving,
        VZVirtualMachineState::Restoring => VmState::Restoring,
        _ => VmState::Other,
    }
}
