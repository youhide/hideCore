//! `/bin/mount` of hideCore's WSL distribution (ADR 0033), for one caller.
//!
//! WSL's `mount.drvfs` connects to Windows' server of the drives and leaves the rest to that
//! program: `mount -i -t 9p SOURCE TARGET -o OPTIONS`, the connection among the options as an
//! open descriptor (`trans=fd,rfdno=5,wfdno=5`). The distribution has nothing but the
//! launcher, so that is it, too. Over virtiofs WSL calls none. (Its source: `MountFilesystem`
//! and `MountPlan9Share` in `src/linux/init/drvfs.cpp` of github.com/microsoft/WSL.)
//!
//! It is no general `mount`: anything else is refused.

use std::io;
use std::os::unix::ffi::OsStringExt;
use std::process::ExitCode;

use rustix::mount::MountFlags;

/// What it is called.
pub const NAME: &str = "mount";
/// The types that WSL mounts by it.
const TYPES: [&str; 2] = ["9p", "virtiofs"];

/// As util-linux ends, which WSL passes on.
const USAGE: u8 = 1;
const FAILED: u8 = 32;

#[derive(Debug, PartialEq, Eq)]
struct Mount<'a> {
    kind: &'a str,
    source: &'a str,
    target: &'a str,
    flags: MountFlags,
    /// What is the file system's own.
    data: String,
}

pub fn run() -> ExitCode {
    // Not as text at once: a program must not end without a word at a strange byte.
    let args: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(|arg| String::from_utf8(arg.into_vec()))
        .collect();
    let args = match &args {
        Ok(args) => args.iter().map(String::as_str).collect(),
        Err(error) => {
            eprintln!("mount: {error}");
            return ExitCode::from(USAGE);
        }
    };
    let mount = match read(args) {
        Ok(mount) => mount,
        Err(why) => {
            eprintln!("mount: {why}: hideCore's takes `-i -t TYPE SOURCE TARGET -o OPTIONS`");
            return ExitCode::from(USAGE);
        }
    };
    let data = std::ffi::CString::new(mount.data.as_str()).expect("arguments have no zeros");
    match rustix::mount::mount(
        mount.source,
        mount.target,
        mount.kind,
        mount.flags,
        data.as_c_str(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "mount: {} on {} as {}: {}",
                mount.source,
                mount.target,
                mount.kind,
                io::Error::from(error)
            );
            ExitCode::from(FAILED)
        }
    }
}

/// Reads the arguments, in whatever order.
fn read(args: Vec<&str>) -> Result<Mount<'_>, String> {
    let (mut kind, mut options, mut places) = (None, None, Vec::new());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let to = match arg {
            // Not to look for a `mount.TYPE`: there is none.
            "-i" => continue,
            "-t" => &mut kind,
            "-o" => &mut options,
            _ if arg.starts_with('-') => return Err(format!("no option {arg}")),
            _ => {
                places.push(arg);
                continue;
            }
        };
        let value = args.next().ok_or_else(|| format!("nothing after {arg}"))?;
        if to.replace(value).is_some() {
            return Err(format!("{arg} twice"));
        }
    }
    let kind = kind.ok_or("no type")?;
    if !TYPES.contains(&kind) {
        return Err(format!("no type {kind}"));
    }
    let [source, target] = places[..] else {
        return Err(format!("{} places", places.len()));
    };
    let (flags, data) = split(options.unwrap_or(""));
    Ok(Mount {
        kind,
        source,
        target,
        flags,
        data,
    })
}

/// What the kernel takes as flags, and what the file system gets, which has to be as it was.
/// The last word on a flag counts.
fn split(options: &str) -> (MountFlags, String) {
    let mut flags = MountFlags::empty();
    let mut data = Vec::new();
    for option in options.split(',').filter(|option| !option.is_empty()) {
        let (flag, on) = match option {
            "defaults" | "async" => (MountFlags::SYNCHRONOUS, false),
            "sync" => (MountFlags::SYNCHRONOUS, true),
            "dirsync" => (MountFlags::DIRSYNC, true),
            "ro" => (MountFlags::RDONLY, true),
            "rw" => (MountFlags::RDONLY, false),
            "nosuid" => (MountFlags::NOSUID, true),
            "suid" => (MountFlags::NOSUID, false),
            "nodev" => (MountFlags::NODEV, true),
            "dev" => (MountFlags::NODEV, false),
            "noexec" => (MountFlags::NOEXEC, true),
            "exec" => (MountFlags::NOEXEC, false),
            "noatime" => (MountFlags::NOATIME, true),
            "atime" => (MountFlags::NOATIME, false),
            "nodiratime" => (MountFlags::NODIRATIME, true),
            "diratime" => (MountFlags::NODIRATIME, false),
            "relatime" => (MountFlags::RELATIME, true),
            "norelatime" => (MountFlags::RELATIME, false),
            "strictatime" => (MountFlags::STRICTATIME, true),
            "nostrictatime" => (MountFlags::STRICTATIME, false),
            _ => {
                data.push(option);
                continue;
            }
        };
        flags.set(flag, on);
    }
    (flags, data.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What WSL makes of `mount.drvfs C:\Users\Ana TARGET -o uid=…,gid=…,cache=0x7`.
    const DRIVE: &str = r"msize=65536,trans=fd,rfdno=5,wfdno=5,cache=mmap,cache=0x7,aname=drvfs;path=C:\Users\Ana Maria;uid=2000000000;gid=2000000000;symlinkroot=/mnt/";

    #[test]
    fn a_drive_as_wsl_mounts_it() {
        let (here, there) = (r"C:\Users\Ana Maria", "/mnt/c/Users/Ana Maria");
        let mount = read(vec!["-i", "-t", "9p", here, there, "-o", DRIVE]).expect("reads");
        assert_eq!(
            (mount.kind, mount.source, mount.target),
            ("9p", here, there)
        );
        assert_eq!(mount.flags, MountFlags::empty());
        // Letter for letter, the descriptors with it.
        assert_eq!(mount.data, DRIVE);
        let turned = vec!["-o", DRIVE, here, "-t", "9p", there, "-i"];
        assert_eq!(read(turned).expect("reads"), mount);
    }

    #[test]
    fn flags_are_the_kernels() {
        let share = r"\\server\share";
        let options = "msize=65536,trans=fd,rfdno=7,wfdno=7,cache=mmap,ro,noatime,nosuid,\
                       aname=drvfs;path=UNC\\server\\share;symlinkroot=/mnt/";
        let mount = read(vec!["-i", "-t", "9p", share, "/mnt/x", "-o", options]).expect("reads");
        assert_eq!(
            mount.flags,
            MountFlags::RDONLY | MountFlags::NOATIME | MountFlags::NOSUID
        );
        assert_eq!(
            mount.data,
            r"msize=65536,trans=fd,rfdno=7,wfdno=7,cache=mmap,aname=drvfs;path=UNC\server\share;symlinkroot=/mnt/"
        );
        assert_eq!(split("ro,nodev,rw"), (MountFlags::NODEV, String::new()));
        assert_eq!(split(",,"), (MountFlags::empty(), String::new()));
    }

    #[test]
    fn the_other_type_has_no_options() {
        let mount = read(vec!["-i", "-t", "virtiofs", "drvfs", "/run/x", "-o", ""]);
        let mount = mount.expect("reads");
        assert_eq!((mount.kind, mount.data.as_str()), ("virtiofs", ""));
    }

    #[test]
    fn anything_else_is_refused() {
        for args in [
            &["-a"][..],
            &[],
            &["-t", "9p", "a"],
            &["-t", "9p", "a", "b", "c"],
            &["a", "b"],
            &["-t", "ext4", "/dev/sda", "/mnt"],
            &["-t", "9p", "a", "b", "-o"],
            &["-t", "9p", "-t", "9p", "a", "b"],
            &["--bind", "a", "b"],
        ] {
            assert!(read(args.to_vec()).is_err(), "{args:?}");
        }
    }
}
