use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSError, NSString, NSURL};
use objc2_virtualization::{
    VZDiskImageCachingMode, VZDiskImageStorageDeviceAttachment, VZDiskImageSynchronizationMode,
    VZFileSerialPortAttachment, VZLinuxBootLoader, VZNATNetworkDeviceAttachment, VZSharedDirectory,
    VZSingleDirectoryShare, VZVirtioBlockDeviceConfiguration,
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
    pub initramfs: PathBuf,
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
        let config = configuration(spec)?;
        let queue = DispatchQueue::new("dev.hidecore.vm", None);
        let config = OnQueue(config);
        let (send, receive) = mpsc::channel();
        let queue_ref = OnQueue(queue.clone());
        queue.exec_sync(move || {
            let config = config;
            let queue_ref = queue_ref;
            let vm = unsafe {
                VZVirtualMachine::initWithConfiguration_queue(
                    VZVirtualMachine::alloc(),
                    &config.0,
                    &queue_ref.0,
                )
            };
            let _ = send.send(OnQueue(vm));
        });
        let vm = receive.recv().map_err(|_| "the VM queue went away")?;
        Ok(Self { queue, vm })
    }

    pub fn state(&self) -> VmState {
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

    /// Waits until the VM reaches `wanted`, for at most `timeout`.
    pub fn wait_for(&self, wanted: VmState, timeout: Duration) -> Result<()> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let now = self.state();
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
        });
        let fd = receive.recv().map_err(|_| "the VM queue went away")??;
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
        })
    }

    /// Runs `work` on the VM's queue and returns its result.
    fn on_queue<R: Send + 'static>(
        &self,
        work: impl FnOnce(&VZVirtualMachine) -> R + Send + 'static,
    ) -> R {
        let vm = OnQueue(self.vm.0.clone());
        let (send, receive) = mpsc::channel();
        let work = OnQueue(work);
        self.queue.exec_async(move || {
            let (vm, work) = (vm, work);
            let _ = send.send((work.0)(&vm.0));
        });
        receive.recv().expect("the VM queue runs every block")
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
        });
        receive
            .recv()
            .map_err(|_| "the VM queue went away".to_owned())?
    }
}

fn configuration(spec: &VmSpec) -> Result<Retained<VZVirtualMachineConfiguration>> {
    unsafe {
        let loader =
            VZLinuxBootLoader::initWithKernelURL(VZLinuxBootLoader::alloc(), &url(&spec.kernel));
        loader.setInitialRamdiskURL(Some(&url(&spec.initramfs)));
        loader.setCommandLine(&NSString::from_str(&spec.command_line));

        let config = VZVirtualMachineConfiguration::new();
        config.setBootLoader(Some(&loader.into_super()));
        config.setCPUCount(spec.cpus);
        config.setMemorySize(spec.memory);

        std::fs::write(&spec.console_log, b"")
            .map_err(|e| format!("{}: {e}", spec.console_log.display()))?;
        let console = VZVirtioConsoleDeviceSerialPortConfiguration::new();
        let attachment = VZFileSerialPortAttachment::initWithURL_append_error(
            VZFileSerialPortAttachment::alloc(),
            &url(&spec.console_log),
            true,
        )
        .map_err(|e| describe(Retained::as_ptr(&e).cast_mut()))?;
        console.setAttachment(Some(&attachment.into_super()));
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
            let directory = VZSharedDirectory::initWithURL_readOnly(
                VZSharedDirectory::alloc(),
                &url(&share.path),
                share.read_only,
            );
            let single = VZSingleDirectoryShare::initWithDirectory(
                VZSingleDirectoryShare::alloc(),
                &directory,
            );
            let device = VZVirtioFileSystemDeviceConfiguration::initWithTag(
                VZVirtioFileSystemDeviceConfiguration::alloc(),
                &NSString::from_str(&share.tag),
            );
            device.setShare(Some(&single.into_super()));
            shares.push(device.into_super());
        }
        config.setDirectorySharingDevices(&NSArray::from_retained_slice(&shares));

        let mut disks = Vec::new();
        for disk in &spec.disks {
            let attachment = VZDiskImageStorageDeviceAttachment::initWithURL_readOnly_cachingMode_synchronizationMode_error(
                VZDiskImageStorageDeviceAttachment::alloc(),
                &url(&disk.path),
                disk.read_only,
                VZDiskImageCachingMode::Automatic,
                VZDiskImageSynchronizationMode::Full,
            )
            .map_err(|e| format!("{}: {}", disk.path.display(), describe(Retained::as_ptr(&e).cast_mut())))?;
            let device = VZVirtioBlockDeviceConfiguration::initWithAttachment(
                VZVirtioBlockDeviceConfiguration::alloc(),
                &attachment.into_super(),
            );
            disks.push(device.into_super());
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
