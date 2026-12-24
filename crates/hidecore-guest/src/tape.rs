//! The `tar` that has a volume and nothing else (ADR 0044, 1 and 2): GNU's, from the base
//! image, with the same options as in the containers that did this before. The files that
//! those wrote have to be read, too.

use std::ffi::{CStr, CString};
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::thread::{self, JoinHandle};

use rustix::process::{PidfdFlags, Signal, WaitOptions, pidfd_open, pidfd_send_signal, waitpid};

use crate::{seal, sys};

/// What both ways must agree on. The labels of SELinux belong to the machine, not to the
/// files.
const BOTH: [&CStr; 7] = [
    c"--file=-",
    c"--directory=/mnt",
    c"--numeric-owner",
    c"--acls",
    c"--xattrs",
    c"--xattrs-include=*",
    c"--xattrs-exclude=security.selinux",
];

const READS: [&CStr; 5] = [
    c"--create",
    c"--format=posix",
    c"--pax-option=delete=atime,delete=ctime",
    c"--sparse",
    c".",
];

const WRITES: [&CStr; 4] = [
    c"--extract",
    c"--preserve-permissions",
    c"--same-owner",
    c"--delay-directory-restore",
];

/// `CAP_CHOWN`, `CAP_DAC_OVERRIDE`, `CAP_FOWNER`, `CAP_FSETID`, `CAP_MKNOD`, `CAP_SETFCAP`,
/// and `CAP_SYS_ADMIN` for `trusted.*` attributes, which Docker in Docker leaves in its
/// volumes. What else that one is good for, the filter refuses.
const RIGHTS: [u32; 7] = [0, 1, 3, 4, 27, 31, 21];

/// What it ends with when files changed while it read them. What it wrote is a whole tar all
/// the same.
pub const CHANGED: i32 = 1;

pub struct Tar {
    /// Of one that writes: it has the whole once this is dropped.
    pub input: Option<PipeWriter>,
    /// Of one that reads.
    pub output: Option<PipeReader>,
    errors: JoinHandle<Vec<u8>>,
    end: PipeReader,
    process: Option<OwnedFd>,
    pid: rustix::process::Pid,
}

/// Has a `tar` of `system` hand out what is in `folder`. It ends with the calling thread.
pub fn read(system: &Path, folder: &Path) -> io::Result<Tar> {
    start(system, folder, false)
}

/// Has one put into `folder` what it is given.
pub fn write(system: &Path, folder: &Path) -> io::Result<Tar> {
    start(system, folder, true)
}

fn start(system: &Path, folder: &Path, writes: bool) -> io::Result<Tar> {
    let path = |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other);
    let (system, folder) = (path(system)?, path(folder)?);
    // What it is to do comes first, and what of last.
    let (first, rest) = if writes {
        WRITES.split_at(1)
    } else {
        READS.split_at(1)
    };
    let args = [&[c"tar"], first, &BOTH, rest].concat();
    let args: Vec<_> = args.into_iter().map(CStr::to_owned).collect();
    let (input, feed) = io::pipe()?;
    let (out, output) = io::pipe()?;
    let (mut said, errors) = io::pipe()?;
    let (end, ends) = io::pipe()?;
    let filter = seal::against_leaving();
    let alone = sys::Alone {
        system: &system,
        folder: &folder,
        writes,
        program: c"/bin/tar",
        args: &args,
        rights: &RIGHTS,
        filter: &filter,
    };
    let stdio = [input.as_fd(), output.as_fd(), errors.as_fd()];
    let pid = sys::alone(&alone, stdio, ends.as_fd())
        .map_err(|error| io::Error::other(format!("starting tar: {error}")))?;
    // It may be over already.
    let process = pidfd_open(pid, PidfdFlags::empty()).ok();
    // Read all along, or a long list of complaints would block it.
    let errors = thread::spawn(move || {
        let mut last = Vec::new();
        let mut buffer = [0; 4096];
        while let Ok(len @ 1..) = said.read(&mut buffer) {
            last.extend_from_slice(&buffer[..len]);
            last.drain(..last.len().saturating_sub(MOST));
        }
        last
    });
    Ok(Tar {
        input: writes.then_some(feed),
        output: (!writes).then_some(out),
        errors,
        end,
        process,
        pid,
    })
}

/// The most that is kept of the complaints: their end.
const MOST: usize = 1024;

impl Tar {
    /// Waits for its end. Returns its exit code and what it complained about.
    pub fn end(mut self) -> io::Result<(i32, String)> {
        drop((self.input.take(), self.output.take()));
        let code = sys::how_it_ended(&mut self.end);
        // The agent has a thread that waits for all processes: then this one is gone.
        let _ = waitpid(Some(self.pid), WaitOptions::empty());
        let said = self.errors.join().expect("only reads");
        let code = code.map_err(|error| io::Error::other(format!("tar: {error}")))?;
        Ok((code, String::from_utf8_lossy(&said).trim().to_owned()))
    }

    /// Ends it, whatever it is at.
    pub fn kill(self) {
        if let Some(process) = &self.process {
            let _ = pidfd_send_signal(process, Signal::KILL);
        }
        let _ = self.end();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    use super::*;

    const HERE: &str = "/";

    /// Has what is `sent` unpacked into `folder`.
    fn unpack(folder: &Path, sent: &[u8]) -> (i32, String) {
        let mut tar = write(Path::new(HERE), folder).unwrap();
        // It may take no more before the end.
        let _ = tar.input.take().unwrap().write_all(sent);
        tar.end().unwrap()
    }

    /// Runs a script of the shell's own words where a `tar` would run, and returns what it
    /// said.
    fn run(folder: &Path, writes: bool, script: &str) -> String {
        let folder = CString::new(folder.as_os_str().as_bytes()).unwrap();
        let args = [c"sh", c"-c", &CString::new(script).unwrap()].map(CStr::to_owned);
        let alone = sys::Alone {
            system: c"/",
            folder: &folder,
            writes,
            program: c"/bin/sh",
            args: &args,
            rights: &RIGHTS,
            filter: &seal::against_leaving(),
        };
        let (mut said, output) = io::pipe().unwrap();
        let (mut end, ends) = io::pipe().unwrap();
        let null = fs::File::open("/dev/null").unwrap();
        let stdio = [null.as_fd(), output.as_fd(), output.as_fd()];
        let pid = sys::alone(&alone, stdio, ends.as_fd()).unwrap();
        drop((output, ends));
        let mut all = String::new();
        said.read_to_string(&mut all).unwrap();
        sys::how_it_ended(&mut end).unwrap();
        waitpid(Some(pid), WaitOptions::empty()).unwrap();
        all
    }

    #[test]
    #[ignore = "needs root"]
    fn it_has_its_folder_and_nothing_else() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("file"), "x").unwrap();
        fs::create_dir(folder.path().join("proc")).unwrap();
        let said = run(folder.path(), true, "echo $$; cd /mnt; echo *");
        // The first of its own processes.
        assert_eq!(said, "1\nfile proc\n");
        // No process of the machine, and no device.
        let said = run(folder.path(), true, "echo /proc/* /sys/* /dev/*");
        let found: Vec<_> = said.split_whitespace().collect();
        assert!(
            found.iter().all(|path| !path.starts_with("/proc/1")
                && !path.starts_with("/sys/kernel")
                && *path != "/dev/vda"),
            "{said}"
        );
        for (writes, script, may) in [
            (true, "echo y > /mnt/new", true),
            (false, "echo y > /mnt/other", false),
            (true, "echo y > /etc/hidecore-was-here", false),
            (true, "echo y > /tmp/hidecore-was-here", false),
            (true, "mount -o remount,rw /", false),
            (true, "umount /mnt", false),
            (true, "chroot /mnt /bin/sh", false),
            (true, "unshare -m true", false),
        ] {
            let said = run(folder.path(), writes, &format!("({script}) && echo done"));
            assert_eq!(said.contains("done"), may, "{script}: {said}");
        }
        assert!(folder.path().join("new").exists());
        assert!(!folder.path().join("other").exists());
    }

    #[test]
    #[ignore = "needs root"]
    fn a_tar_puts_nothing_outside() {
        let outside = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let from = tempfile::tempdir().unwrap();
        let file = from.path().join("file");
        fs::write(&file, "x").unwrap();
        // A link that leads out, and then a file through it.
        symlink(outside.path(), from.path().join("way")).unwrap();
        let named = |name: &str| format!("--transform=s,^file$,{name},");
        let outside_path = outside.path().display();
        let absolute = named(&format!("{outside_path}/absolute"));
        let archive = from.path().join("archive");
        for (more, args) in [
            (false, vec!["way"]),
            (true, vec![&*absolute, "file"]),
            (true, vec!["--transform=s,^file$,../../../up,", "file"]),
            (true, vec!["--transform=s,^file$,way/through,", "file"]),
            (true, vec!["file"]),
        ] {
            let status = Command::new("/bin/tar")
                .arg(if more { "--append" } else { "--create" })
                .args(["--absolute-names", "--file"])
                .arg(&archive)
                .arg("--directory")
                .arg(from.path())
                .args(args)
                .status();
            assert!(status.unwrap().success());
        }
        let (code, said) = unpack(folder.path(), &fs::read(&archive).unwrap());
        assert_ne!(code, 0, "{said}");
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0, "{said}");
        assert!(!Path::new("/up").exists());
        assert!(folder.path().join("file").exists());
    }

    #[test]
    #[ignore = "needs root"]
    fn it_says_why_it_failed_and_ends_when_it_is_told_to() {
        let folder = tempfile::tempdir().unwrap();
        let (code, said) = unpack(folder.path(), b"no tar");
        assert_eq!(code, 2);
        assert!(said.starts_with("tar: This does not look like"), "{said}");
        // A full disk.
        let small = tempfile::tempdir().unwrap();
        let mount = ["-t", "tmpfs", "-o", "size=256k", "small"];
        let mounted = Command::new("mount").args(mount).arg(small.path()).status();
        assert!(mounted.unwrap().success());
        let from = tempfile::tempdir().unwrap();
        fs::write(from.path().join("large"), vec![7; 1 << 20]).unwrap();
        let mut tar = read(Path::new(HERE), from.path()).unwrap();
        let mut all = Vec::new();
        tar.output.take().unwrap().read_to_end(&mut all).unwrap();
        assert_eq!(tar.end().unwrap(), (0, String::new()));
        let (code, said) = unpack(small.path(), &all);
        let unmounted = Command::new("umount").arg(small.path()).status();
        assert!(unmounted.unwrap().success());
        assert_eq!(code, 2);
        assert!(said.contains("tar: ./large: "), "{said}");
        // One that waits for more.
        let tar = write(Path::new(HERE), folder.path()).unwrap();
        tar.kill();
        let gone = read(Path::new("/none"), folder.path()).unwrap();
        let error = gone.end().unwrap_err().to_string();
        assert!(error.contains("the system it sees"), "{error}");
    }
}
