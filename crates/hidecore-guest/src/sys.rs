//! The guest's only unsafe code (ADRs 0011 and 0023): entering new namespaces,
//! tying a child's life to its parent's, starting a program that sees next to
//! nothing (ADR 0044), and what rustix has no call for.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

use rustix::fs::CWD;
use rustix::process::{Pid, Signal};
use rustix::thread::UnshareFlags;

/// Moves the calling process into new namespaces of the kinds in `flags`.
///
/// # Panics
///
/// If `flags` asks for a new file descriptor table (`FILES`), which is the
/// one case rustix guards with `unsafe`.
pub fn unshare(flags: UnshareFlags) -> io::Result<()> {
    assert!(
        !flags.contains(UnshareFlags::FILES),
        "unshare never splits the file descriptor table"
    );
    // SAFETY: rustix makes `unshare` unsafe only because `CLONE_FILES` could
    // leave other threads with descriptors this thread no longer shares. That
    // flag is excluded above; every other namespace kind is safe to enter.
    unsafe { rustix::thread::unshare_unsafe(flags) }.map_err(io::Error::from)
}

/// Whether two threads have one table of descriptors (`kcmp`, `KCMP_FILES`).
pub fn same_files(one: u32, other: u32) -> io::Result<bool> {
    /// From the kernel's `linux/kcmp.h`.
    const FILES: libc::c_long = 2;
    // SAFETY: the call takes numbers only, and changes nothing.
    match unsafe { libc::syscall(libc::SYS_kcmp, one, other, FILES, 0, 0) } {
        -1 => Err(io::Error::last_os_error()),
        order => Ok(order == 0),
    }
}

/// Gives the calling thread a table of descriptors of its own, for [`crate::held`].
#[cfg(test)]
pub fn own_files() {
    // SAFETY: the thread has a copy of the table, and shares none of what it opens after. Its
    // test hands no descriptor to another thread.
    unsafe { rustix::thread::unshare_unsafe(UnshareFlags::FILES) }.expect("a table of its own");
}

/// Makes the process `command` starts receive SIGKILL when its parent dies,
/// so an environment never outlives its launcher.
pub fn die_with_parent(command: &mut tokio::process::Command) {
    // SAFETY: the closure runs in the child between fork and exec, where only
    // async-signal-safe calls are allowed: it makes one system call, prctl,
    // and allocates nothing.
    unsafe {
        command.pre_exec(|| {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
                .map_err(io::Error::from)
        });
    }
}

/// The same for a command of the standard library's.
pub fn end_with_parent(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: as in [`die_with_parent`].
    unsafe {
        command.pre_exec(|| {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
                .map_err(io::Error::from)
        });
    }
}

/// Grows the mounted ext4 that `inside` is a file or folder of to `blocks` of its
/// blocks. One that has them already stays as it is.
pub fn grow_ext4(inside: BorrowedFd, blocks: u64) -> io::Result<()> {
    /// `EXT4_IOC_RESIZE_FS`, from the kernel's `fs/ext4/ext4.h`.
    const RESIZE: libc::Ioctl = libc::_IOW::<u64>(b'f' as u32, 16);
    // SAFETY: the call only reads one `u64` through the pointer, which outlives it.
    match unsafe { libc::ioctl(inside.as_raw_fd(), RESIZE, &raw const blocks) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The same for a mounted XFS.
pub fn grow_xfs(inside: BorrowedFd, blocks: u64) -> io::Result<()> {
    /// `struct xfs_growfs_data`, from the kernel's `fs/xfs/libxfs/xfs_fs.h`.
    #[repr(C)]
    struct Grow {
        blocks: u64,
        /// How much of it may be inodes at most, in percent.
        inodes: u32,
    }
    /// `XFS_IOC_FSGROWFSDATA`, from the same.
    const GROW: libc::Ioctl = libc::_IOW::<Grow>(b'X' as u32, 110);
    // What `mkfs.xfs` chooses for a disk below 1 TB. It is written anew with the size.
    let grow = Grow { blocks, inodes: 25 };
    // SAFETY: the call only reads one `Grow` through the pointer, which outlives it.
    match unsafe { libc::ioctl(inside.as_raw_fd(), GROW, &raw const grow) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Tells the disk below the file system that `inside` is a file or folder of which of its
/// blocks nothing uses, among the `length` bytes from `start`. Returns how many bytes those are,
/// and `None` where the file system has ended before `start`.
pub fn trim(inside: BorrowedFd, start: u64, length: u64) -> io::Result<Option<u64>> {
    /// `struct fstrim_range`, from the kernel's `linux/fs.h`.
    #[repr(C)]
    struct Range {
        start: u64,
        length: u64,
        shortest: u64,
    }
    /// `FITRIM`, from the same.
    const TRIM: libc::Ioctl = libc::_IOWR::<Range>(b'X' as u32, 121);
    let mut range = Range {
        start,
        length,
        shortest: 0,
    };
    // SAFETY: the call reads and writes one `Range` through the pointer, which outlives it.
    match unsafe { libc::ioctl(inside.as_raw_fd(), TRIM, &raw mut range) } {
        -1 => match io::Error::last_os_error() {
            error if start > 0 && error.raw_os_error() == Some(libc::EINVAL) => Ok(None),
            error => Err(error),
        },
        _ => Ok(Some(range.length)),
    }
}

/// Makes a mount that is not attached yet show its files with the owners that
/// the user namespace `users` maps them to.
pub fn map_owners(mount: BorrowedFd, users: BorrowedFd) -> io::Result<()> {
    set_mount(
        mount,
        libc::mount_attr {
            attr_set: libc::MOUNT_ATTR_IDMAP,
            attr_clr: 0,
            propagation: 0,
            userns_fd: users.as_raw_fd() as u64,
        },
    )
}

/// Sets and clears limits (`MOUNT_ATTR_RDONLY` and such) of a mount, attached or not yet,
/// whose others stay, and has it share nothing with other mounts.
pub fn limit_mount(mount: BorrowedFd, set: u64, clear: u64) -> io::Result<()> {
    set_mount(
        mount,
        libc::mount_attr {
            attr_set: set,
            attr_clr: clear,
            propagation: libc::MS_PRIVATE,
            userns_fd: 0,
        },
    )
}

/// Makes a tree of mounts that is not attached yet read-only, every one of them,
/// also when more are made under what it is a copy of.
pub fn read_only(tree: BorrowedFd) -> io::Result<()> {
    set_mounts(
        tree,
        libc::AT_RECURSIVE,
        libc::mount_attr {
            attr_set: libc::MOUNT_ATTR_RDONLY,
            attr_clr: 0,
            propagation: libc::MS_PRIVATE,
            userns_fd: 0,
        },
    )
}

/// Makes one mount that is not attached yet read-only. What is mounted in it is as it was, and
/// it still follows what it is a copy of.
pub fn read_only_itself(mount: BorrowedFd) -> io::Result<()> {
    set_mount(
        mount,
        libc::mount_attr {
            attr_set: libc::MOUNT_ATTR_RDONLY,
            attr_clr: 0,
            propagation: 0,
            userns_fd: 0,
        },
    )
}

fn set_mount(mount: BorrowedFd, attributes: libc::mount_attr) -> io::Result<()> {
    set_mounts(mount, 0, attributes)
}

fn set_mounts(mount: BorrowedFd, which: i32, attributes: libc::mount_attr) -> io::Result<()> {
    // SAFETY: the path is a C string and the attributes are a `mount_attr` of
    // the size that is passed; both outlive the call, which keeps neither. The
    // mount's descriptor is borrowed, so it is open.
    let result = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            mount.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH | which,
            &raw const attributes,
            size_of::<libc::mount_attr>(),
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Opens a file by the handle the kernel has of it, to look at and no more
/// (`O_PATH`). `mount` is any open folder of the same file system.
pub fn open_handle(mount: BorrowedFd, kind: i32, handle: &[u8]) -> io::Result<OwnedFd> {
    /// The kernel's `file_handle`, with room for the longest.
    #[repr(C)]
    struct Handle {
        len: u32,
        kind: i32,
        bytes: [u8; libc::MAX_HANDLE_SZ as usize],
    }
    let mut whole = Handle {
        len: handle.len() as u32,
        kind,
        bytes: [0; libc::MAX_HANDLE_SZ as usize],
    };
    whole
        .bytes
        .get_mut(..handle.len())
        .ok_or(io::ErrorKind::InvalidInput)?
        .copy_from_slice(handle);
    // SAFETY: `Handle` begins as `file_handle` does and holds the `len` bytes it
    // says; it outlives the call, which only reads it. The descriptor is
    // borrowed, so it is open.
    let file = unsafe {
        libc::syscall(
            libc::SYS_open_by_handle_at,
            mount.as_raw_fd(),
            &raw const whole,
            libc::O_PATH | libc::O_CLOEXEC,
        )
    };
    if file < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has just made it, and nobody else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(file as i32) })
}

/// What a program sees that [`alone`] starts.
pub struct Alone<'a> {
    /// The folder with the system it sees, only to be read. It has a folder `mnt`.
    pub system: &'a CStr,
    /// The one folder besides, which is at `/mnt`.
    pub folder: &'a CStr,
    pub writes: bool,
    /// The program's path in that system.
    pub program: &'a CStr,
    /// What it is called, and what it is told.
    pub args: &'a [CString],
    /// All the rights it has, as root of itself (`CAP_…`).
    pub rights: &'a [u32],
    /// What the kernel refuses to it besides.
    pub filter: &'a [libc::sock_filter],
}

/// Where a program that runs alone is on the way.
const STEPS: [&str; 8] = [
    "starting it",
    "namespaces",
    "the system it sees",
    "its folder",
    "its root",
    "its rights",
    "its filter",
    "the program",
];

/// What an [`alone`] writes at its end: whether the program ended by itself, by a signal, or
/// never began, and with which code, signal, or error at which step.
const CODE: i32 = 0;
const SIGNAL: i32 = 1;
const NEVER: i32 = 2;

/// Reads how a program ended that [`alone`] started: its code, or 128 and its signal.
pub fn how_it_ended(mut end: impl io::Read) -> io::Result<i32> {
    let mut words = [0; 12];
    end.read_exact(&mut words)
        .map_err(|_| io::Error::other("it was ended"))?;
    let word = |at: usize| {
        let bytes = words[4 * at..].first_chunk().expect("three words");
        i32::from_ne_bytes(*bytes)
    };
    match word(0) {
        CODE => Ok(word(1)),
        SIGNAL => Ok(128 + word(1)),
        _ => {
            let step = usize::try_from(word(2)).ok().and_then(|at| STEPS.get(at));
            Err(io::Error::other(format!(
                "{}: {}",
                step.unwrap_or(&"its start"),
                io::Error::from_raw_os_error(word(1))
            )))
        }
    }
}

fn say_end(end: BorrowedFd, words: [i32; 3]) {
    let mut bytes = [0; 12];
    for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *to = word.to_ne_bytes();
    }
    let _ = rustix::io::write(end, &bytes);
}

/// Starts a program that has nothing of this system but what `alone` says: its own mounts,
/// processes and network. `stdio` is its input, output and errors. `end` gets how it ended,
/// for [`how_it_ended`]; who waits for the process that this returns learns nothing.
///
/// That process goes when the thread ends that called this, and the program with it.
pub fn alone(alone: &Alone, stdio: [BorrowedFd; 3], end: BorrowedFd) -> io::Result<Pid> {
    let mut args: Vec<_> = alone.args.iter().map(|arg| arg.as_ptr()).collect();
    args.push(std::ptr::null());
    let environment = [c"PATH=/usr/bin:/bin".as_ptr(), std::ptr::null()];
    // SAFETY: this process has other threads, so until `execve` a child may only do what is
    // allowed in a signal's handler: `outer` and `inner` make system calls and touch no lock
    // and no heap. What they borrow is copied with the process.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        // SAFETY: as above, and it does not return.
        0 => unsafe { outer(alone, stdio, end, &args, &environment) },
        pid => Ok(Pid::from_raw(pid).expect("a process")),
    }
}

/// Waits for the program, in a process of its own: the first in the new namespace of
/// processes is the program itself.
///
/// # Safety
///
/// Only in a new process. `args` and `environment` end with a null.
unsafe fn outer(
    alone: &Alone,
    stdio: [BorrowedFd; 3],
    end: BorrowedFd,
    args: &[*const libc::c_char],
    environment: &[*const libc::c_char],
) -> ! {
    let error = |error: rustix::io::Errno, step: i32| [NEVER, error.raw_os_error(), step];
    let words = (|| {
        let kill = Some(Signal::KILL);
        rustix::process::set_parent_process_death_signal(kill).map_err(|no| error(no, 0))?;
        // SAFETY: it asks for no table of descriptors of its own.
        unsafe { rustix::thread::unshare_unsafe(UnshareFlags::NEWPID) }
            .map_err(|no| error(no, 1))?;
        // SAFETY: as in `alone`. The child does not return.
        let program = match unsafe { libc::fork() } {
            -1 => return Err([NEVER, errno(), 0]),
            0 => unsafe {
                let words = inner(alone, stdio, args, environment);
                say_end(end, words);
                libc::_exit(127)
            },
            program => program,
        };
        // It has the ends of all pipes, which would never end then.
        // SAFETY: the calls take numbers, and what is closed is not used any more: `end` is
        // from here on number 3, which stays.
        let mut status = 0;
        unsafe {
            if end.as_raw_fd() != 3 {
                libc::dup2(end.as_raw_fd(), 3);
            }
            libc::syscall(libc::SYS_close_range, 4, libc::c_uint::MAX, 0);
            while libc::waitpid(program, &mut status, 0) < 0 {
                if errno() != libc::EINTR {
                    return Err([NEVER, errno(), 0]);
                }
            }
        }
        if libc::WIFSIGNALED(status) {
            return Ok([SIGNAL, libc::WTERMSIG(status), 0]);
        }
        Ok([CODE, libc::WEXITSTATUS(status), 0])
    })();
    // SAFETY: the end's number is 3 since the program began. If it did not, it is the one
    // that was given. A program that never began has said so itself, and is read first.
    unsafe {
        let end = match words {
            Ok(_) => BorrowedFd::borrow_raw(3),
            Err(_) => end,
        };
        say_end(end, words.unwrap_or_else(|words| words));
        libc::_exit(0)
    }
}

fn errno() -> i32 {
    // SAFETY: it is this thread's own.
    unsafe { *libc::__errno_location() }
}

/// Becomes the program. Returns why it could not.
///
/// # Safety
///
/// As for [`outer`].
unsafe fn inner(
    alone: &Alone,
    stdio: [BorrowedFd; 3],
    args: &[*const libc::c_char],
    environment: &[*const libc::c_char],
) -> [i32; 3] {
    use rustix::mount::{
        MountPropagationFlags, MoveMountFlags, OpenTreeFlags, UnmountFlags, mount_change,
        move_mount, open_tree, unmount,
    };

    let mut step = 0;
    let mut become_it = || -> io::Result<()> {
        rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
        step = 1;
        // SAFETY: as in `outer`.
        unsafe {
            rustix::thread::unshare_unsafe(
                UnshareFlags::NEWNS
                    | UnshareFlags::NEWNET
                    | UnshareFlags::NEWIPC
                    | UnshareFlags::NEWUTS
                    | UnshareFlags::NEWCGROUP,
            )?;
        }
        mount_change(
            c"/",
            MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
        )?;
        step = 2;
        let copy = OpenTreeFlags::OPEN_TREE_CLONE
            | OpenTreeFlags::OPEN_TREE_CLOEXEC
            | OpenTreeFlags::AT_SYMLINK_NOFOLLOW;
        let limits = libc::MOUNT_ATTR_NOSUID | libc::MOUNT_ATTR_NODEV;
        let system = open_tree(CWD, alone.system, copy)?;
        limit_mount(system.as_fd(), limits | libc::MOUNT_ATTR_RDONLY, 0)?;
        step = 3;
        let folder = open_tree(CWD, alone.folder, copy)?;
        let read = if alone.writes {
            0
        } else {
            libc::MOUNT_ATTR_RDONLY
        };
        limit_mount(folder.as_fd(), limits | libc::MOUNT_ATTR_NOEXEC | read, 0)?;
        step = 4;
        let to_path = MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH;
        move_mount(&system, c"", CWD, c"/mnt", to_path)?;
        move_mount(&folder, c"", CWD, c"/mnt/mnt", to_path)?;
        rustix::process::chdir(c"/mnt")?;
        // The old root is over the new one then, and goes.
        rustix::process::pivot_root(c".", c".")?;
        unmount(c".", UnmountFlags::DETACH)?;
        rustix::process::chdir(c"/")?;
        step = 5;
        for right in 0..64 {
            // SAFETY: the call takes numbers. The last ones the kernel does not know.
            if !alone.rights.contains(&right)
                && unsafe { libc::prctl(libc::PR_CAPBSET_DROP, right, 0, 0, 0) } != 0
                && errno() != libc::EINVAL
            {
                return Err(io::Error::last_os_error());
            }
        }
        for (number, file) in stdio.iter().enumerate() {
            // SAFETY: the calls take numbers; the three that every program has are its own.
            if unsafe { libc::dup2(file.as_raw_fd(), number as i32) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        step = 6;
        filter_calls(alone.filter, false)?;
        step = 7;
        // SAFETY: both lists end with a null, and all that they point to is there.
        unsafe { libc::execve(alone.program.as_ptr(), args.as_ptr(), environment.as_ptr()) };
        Err(io::Error::last_os_error())
    };
    let error = become_it().err().and_then(|error| error.raw_os_error());
    [NEVER, error.unwrap_or(libc::EINVAL), step]
}

/// Has the kernel ask `filter` about each system call of this thread, and of all that it
/// starts, for good. `alone` is for a program without rights in its user namespace: none that
/// it starts can then get any by its file.
pub fn filter_calls(filter: &[libc::sock_filter], alone: bool) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(io::Error::other)?,
        filter: filter.as_ptr().cast_mut(),
    };
    if alone {
        rustix::thread::set_no_new_privs(true)?;
    }
    // SAFETY: the program points to `len` instructions, and both outlive the call, which
    // copies them and changes none.
    let result = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            0,
            &raw const program,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Leaves none of what this process has open to those it starts, but for the three that every
/// program has.
pub fn leave_nothing_open() -> io::Result<()> {
    // SAFETY: the call takes numbers, and closes nothing now.
    let result = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Makes this process, all its threads, an ordinary user's for good.
pub fn become_user(id: u32) -> io::Result<()> {
    // SAFETY: the calls take numbers, and no groups through a pointer to none.
    let worked = unsafe {
        libc::setgroups(0, std::ptr::null()) == 0
            && libc::setresgid(id, id, id) == 0
            && libc::setresuid(id, id, id) == 0
    };
    if worked {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A system call of a 32-bit program, which a 64-bit one can make, too.
///
/// # Safety
///
/// As with every system call, by what it does with its arguments.
#[cfg(target_arch = "x86_64")]
unsafe fn old(number: i32, first: i32, second: i32) -> io::Result<libc::c_long> {
    let mut result = number;
    // SAFETY: `int 0x80` keeps all registers but the one with its result. The one that Rust
    // does not lend out is put back.
    unsafe {
        std::arch::asm!(
            "xchg rbx, {first:r}",
            "int 0x80",
            "xchg rbx, {first:r}",
            first = inout(reg) i64::from(first) => _,
            inout("eax") result,
            in("ecx") second,
            in("edx") 0,
        );
    }
    if result < 0 {
        return Err(io::Error::from_raw_os_error(-result));
    }
    Ok(result.into())
}

/// Tries each way to the kernel's log that there is without a file, for [`crate::seal`]: it
/// asks how long that is.
#[cfg(test)]
pub fn log_ways() -> Vec<(&'static str, io::Result<()>)> {
    const SIZE: i32 = 10;
    let said = |result: libc::c_long| match result {
        0.. => Ok(()),
        _ => Err(io::Error::last_os_error()),
    };
    // SAFETY: for the size, the kernel looks at no pointer.
    unsafe {
        #[cfg_attr(not(target_arch = "x86_64"), allow(unused_mut))]
        let mut ways = vec![("syslog", said(libc::syscall(libc::SYS_syslog, SIZE, 0, 0)))];
        #[cfg(target_arch = "x86_64")]
        ways.extend([
            ("32-bit syslog", old(103, SIZE, 0).map(drop)),
            (
                "x32 syslog",
                said(libc::syscall(0x4000_0000 | 103, SIZE, 0, 0)),
            ),
        ]);
        ways
    }
}

/// Tries each way to a socket of vsock that there is, for [`crate::seal`].
pub fn vsock_ways() -> Vec<(&'static str, io::Result<()>)> {
    /// Closes what a way made.
    fn made(result: libc::c_long) -> io::Result<()> {
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the kernel has just made it, and nobody else has it.
        drop(unsafe { OwnedFd::from_raw_fd(result as i32) });
        Ok(())
    }
    let (vsock, stream) = (
        libc::c_long::from(libc::AF_VSOCK),
        libc::c_long::from(libc::SOCK_STREAM),
    );
    let mut pair = [0i32; 2];
    let mut parameters = [0u8; 120];
    // SAFETY: each call takes numbers and at most a pointer to room of the size that it
    // fills, which outlives it.
    unsafe {
        #[cfg_attr(not(target_arch = "x86_64"), allow(unused_mut))]
        let mut ways = vec![
            (
                "socket",
                made(libc::syscall(libc::SYS_socket, vsock, stream, 0)),
            ),
            (
                "socket, with more in the upper half of its family",
                made(libc::syscall(libc::SYS_socket, vsock | 1 << 32, stream, 0)),
            ),
            (
                "socketpair",
                // The kernel has none of vsock. It says so itself with another error.
                match libc::syscall(libc::SYS_socketpair, vsock, stream, 0, pair.as_mut_ptr()) {
                    0 => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                },
            ),
            (
                "io_uring",
                made(libc::syscall(
                    libc::SYS_io_uring_setup,
                    2,
                    parameters.as_mut_ptr(),
                )),
            ),
        ];
        #[cfg(target_arch = "x86_64")]
        {
            ways.push((
                "32-bit socket",
                old(359, libc::AF_VSOCK, libc::SOCK_STREAM).and_then(made),
            ));
            // Its arguments are behind a pointer, which has to be a short one.
            let page = libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_32BIT,
                -1,
                0,
            );
            if page != libc::MAP_FAILED {
                page.cast::<[i32; 3]>()
                    .write([libc::AF_VSOCK, libc::SOCK_STREAM, 0]);
                ways.push((
                    "32-bit socketcall",
                    old(102, 1, page as usize as i32).and_then(made),
                ));
                libc::munmap(page, 4096);
            }
            ways.push((
                "x32 socket",
                made(libc::syscall(0x4000_0000 | 41, vsock, stream, 0)),
            ));
        }
        ways
    }
}

/// The one that asks busybox's init.
pub const POWER_OFF: Signal = Signal::USR2;

/// The signal that asks systemd, as PID 1, to shut down: `SIGRTMIN+3`, by the
/// numbers glibc has, whatever our own libc keeps for itself.
pub const HALT: Signal = {
    // SAFETY: 37 is a real-time signal of Linux's, not 0. No handler for it is
    // set here: it is only sent.
    unsafe { Signal::from_raw_unchecked(37) }
};
