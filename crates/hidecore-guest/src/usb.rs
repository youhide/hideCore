//! USB serial adapters that the host makes up (ADR 0046). The kernel has a made-up controller for
//! them, `vhci_hcd`, and talks to each device over a socket that it is handed.
//!
//! That socket is one of ours, and what goes through it crosses to the host as every stream
//! does (ADR 0019). The kernel never has the connection to the host itself.

use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use hidecore_core::usb::NAMES;
use tokio::net::UnixStream;

use crate::machine::devices;

const CONTROLLER: &str = "/sys/devices/platform/vhci_hcd.0";
/// Bus 1, device 2: the kernel only passes it on.
const DEVICE: u32 = 1 << 16 | 2;
/// The kernel's word for a port of the controller that has nothing.
const FREE: &str = "004";

/// Until the kernel knows a new device. It takes half a second.
const PATIENCE: Duration = Duration::from_secs(20);

/// How often it is looked for meanwhile.
const OFTEN: Duration = Duration::from_millis(50);

/// One device that was attached.
pub struct Device {
    port: u32,
    link: PathBuf,
}

/// Whether this Linux takes devices at all. That of a computer with Linux has its own.
pub fn is_there() -> bool {
    Path::new(CONTROLLER).exists()
}

/// Has the kernel attach a device. Returns it with our end of what they say to each other. The
/// device is there for as long as that end is open.
pub fn attach(speed: u32, name: &str) -> io::Result<(Device, UnixStream)> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    if !is_a_name(name) {
        return Err(io::Error::other(format!("{name:?} is no name for a port")));
    }
    let controller = Path::new(CONTROLLER);
    let _turn = ONE_AT_A_TIME.lock().expect("never poisoned");
    let status =
        fs::read_to_string(controller.join("status")).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other("the Linux that hideCore runs has no USB"),
            _ => error,
        })?;
    let port = free_port(&status)
        .ok_or_else(|| io::Error::other("Linux has as many USB devices as it can"))?;
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
    ours.set_nonblocking(true)?;
    let ours = UnixStream::from_std(ours)?;
    let line = format!("{port} {} {DEVICE} {speed}", theirs.as_raw_fd());
    fs::write(controller.join("attach"), line)?;
    let link = Path::new(NAMES).join(name);
    Ok((Device { port, link }, ours))
}

/// Waits until there is a port of this name, which every program can open.
pub async fn comes(name: &str) -> io::Result<()> {
    if !is_a_name(name) {
        return Err(io::Error::other(format!("{name:?} is no name for a port")));
    }
    let link = Path::new(NAMES).join(name);
    let looking = async {
        while !link.is_symlink() {
            tokio::time::sleep(OFTEN).await;
        }
    };
    let late = |_| io::Error::other(format!("USB: Linux made no serial port of {name}"));
    tokio::time::timeout(PATIENCE, looking).await.map_err(late)
}

/// Whether it may name a file there.
fn is_a_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && !matches!(name, "." | "..")
        && !name.contains(|c: char| c == '/' || c.is_control())
}

/// The first port of the controller that takes one. Only those named `hs` are for devices as fast
/// as ours.
fn free_port(status: &str) -> Option<u32> {
    status.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (hub, port, state) = (words.next()?, words.next()?, words.next()?);
        (hub == "hs" && state == FREE).then(|| port.parse().ok())?
    })
}

impl Device {
    /// Gives the device its name when Linux has made its file, and takes it back when this is
    /// dropped. Ends only with an error: then the device is of no use, and is to go. One that does
    /// not answer also holds up the others, as Linux asks one after the other what it is.
    pub async fn keep_name(self) -> io::Error {
        let link = self.link.display();
        let looking = async {
            loop {
                if let Some(file) = self.file(Path::new(CONTROLLER)) {
                    match for_all(&Path::new("/dev").join(&file)) {
                        Ok(true) => break Ok(file),
                        Ok(false) => {}
                        // The kernel says that there is a port before it makes the port's file.
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => {
                            break Err(io::Error::new(
                                error.kind(),
                                format!("USB: {file}: {error}"),
                            ));
                        }
                    }
                }
                tokio::time::sleep(OFTEN).await;
            }
        };
        let file = match tokio::time::timeout(PATIENCE, looking).await {
            Ok(Ok(file)) => file,
            Ok(Err(error)) => return error,
            Err(_) => {
                return io::Error::other(format!("USB: Linux made no serial port of {link}"));
            }
        };
        // The machines first: who waits for the name finds it with them too.
        let name = self.link.file_name().unwrap_or_default().to_string_lossy();
        let _there = devices::There::new(&name, Path::new("/dev").join(&file));
        match Link::new(&self.link, &file) {
            Ok(_link) => {
                log!("USB: {file} is {link}");
                std::future::pending().await
            }
            Err(error) => io::Error::new(error.kind(), format!("USB: {link}: {error}")),
        }
    }

    /// What the device's file in `/dev` is called: `ttyACM0`.
    fn file(&self, controller: &Path) -> Option<String> {
        let buses = fs::read_dir(controller).ok()?.flatten();
        let mut files = buses.filter_map(|bus| {
            let folder = bus.file_name().into_string().ok()?;
            let number: u32 = folder.strip_prefix("usb")?.parse().ok()?;
            let device = format!("{number}-{}", self.port + 1);
            let interface = format!("{device}/{device}:1.0/tty");
            let file = fs::read_dir(bus.path().join(interface)).ok()?.next()?;
            file.ok()?.file_name().into_string().ok()
        });
        files.next()
    }
}

/// The group of serial ports on Debian, Ubuntu and Alpine.
const DIALOUT: u32 = 20;

/// Lets every user open it, also the ordinary one of a container, as Docker gives a container's
/// file the owner and the rights of ours. The user gave the port to Linux for that, and who runs
/// containers here could make themselves root anyway.
///
/// Returns whether it was so already. The kernel makes the file first and sets its rights after,
/// so ours hold only if they are still there at the next look.
fn for_all(file: &Path) -> io::Result<bool> {
    let now = fs::metadata(file)?;
    if (now.gid(), now.mode() & 0o777) == (DIALOUT, 0o666) {
        return Ok(true);
    }
    std::os::unix::fs::chown(file, None, Some(DIALOUT))?;
    fs::set_permissions(file, fs::Permissions::from_mode(0o666))?;
    Ok(false)
}

/// A name for a file of `/dev`, until it is dropped.
struct Link<'a> {
    at: &'a Path,
    to: PathBuf,
}

impl<'a> Link<'a> {
    fn new(at: &'a Path, file: &str) -> io::Result<Self> {
        fs::create_dir_all(at.parent().unwrap_or(Path::new("/")))?;
        let to = Path::new("../..").join(file);
        // Of two with one name, the last has it.
        match fs::remove_file(at) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => symlink(&to, at)?,
        }
        Ok(Self { at, to })
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        if fs::read_link(self.at).is_ok_and(|to| to == self.to) {
            let _ = fs::remove_file(self.at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_port_is_found() {
        let status = "\
hub port sta spd dev      sockfd local_busid
hs  0000 006 002 00010002 000009 1-2
hs  0001 005 000 00010002 000011 0-0
hs  0002 004 000 00000000 000000 0-0
hs  0003 004 000 00000000 000000 0-0
";
        assert_eq!(free_port(status), Some(2));
        let full = status.replace(" 004 ", " 006 ");
        assert_eq!(free_port(&full), None);
        // One for faster devices.
        assert_eq!(free_port("ss  0008 004 000 00000000 000000 0-0"), None);
        assert_eq!(free_port(""), None);
    }

    #[test]
    fn a_name_is_one_file() {
        for name in ["usb-FTDI_FT232R_A5-if00", "é"] {
            assert!(is_a_name(name), "{name}");
        }
        for name in ["", ".", "..", "a/b", "../x", "a\nb", &"x".repeat(256)] {
            assert!(!is_a_name(name), "{name}");
        }
    }

    #[test]
    fn a_device_is_found_and_named_while_it_is_there() {
        let folder = tempfile::tempdir().unwrap();
        let device = Device {
            port: 2,
            link: folder.path().join("serial/by-id/usb-A-if00"),
        };
        assert_eq!(device.file(folder.path()), None);
        // Another one, and one that has no file yet.
        for path in ["usb1/1-1/1-1:1.0/tty/ttyACM0", "usb1/1-3/1-3:1.0"] {
            fs::create_dir_all(folder.path().join(path)).unwrap();
        }
        assert_eq!(device.file(folder.path()), None);
        fs::create_dir_all(folder.path().join("usb1/1-3/1-3:1.0/tty/ttyACM1")).unwrap();
        let file = device.file(folder.path()).unwrap();
        assert_eq!(file, "ttyACM1");

        let link = Link::new(&device.link, &file).unwrap();
        let to = fs::read_link(&device.link).unwrap();
        assert_eq!(to, Path::new("../../ttyACM1"));
        let second = Link::new(&device.link, "ttyACM2").unwrap();
        drop(link);
        assert!(device.link.is_symlink(), "it is the second's now");
        drop(second);
        assert!(!device.link.is_symlink());
    }
}
