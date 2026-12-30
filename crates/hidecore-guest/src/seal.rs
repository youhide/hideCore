//! What the kernel refuses to programs whatever their rights: a filter that keeps the box in
//! WSL from making a socket of vsock (ADR 0033, 1), and one that keeps the kernel's log from
//! machines.
//!
//! A third is for the `tar` that copies volumes (ADR 0044, 2), which reads what strangers wrote.
//!
//! WSL serves the user's drives to its VM over vsock, and a container with `--privileged`
//! could connect there, around everything that says which folders are shared: namespaces do
//! not separate vsock. So the kernel refuses such a socket to the box, by every way there is
//! to one:
//!
//! - `socket` and `socketpair`, by the numbers of each kind of program the kernel runs;
//! - `socketcall`, the 32-bit way, whose arguments a filter cannot see: its two calls that
//!   make sockets are refused altogether. C libraries have used `socket` itself for years;
//! - `io_uring`, which makes sockets without a system call for each: it cannot be set up.
//!   Programs that would use it take their other way, as they do in a container of Docker's;
//! - the numbers of the x32 kind, which nobody uses.
//!
//! What was open before stays open, so the launcher gives the box no such socket.

use libc::{BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W};
use libc::{SECCOMP_RET_ALLOW, SECCOMP_RET_ERRNO, sock_filter};

/// Where the kernel puts them for a filter (`struct seccomp_data`).
const NUMBER: u32 = 0;
const KIND: u32 = 4;
/// The lower half of the first argument. The kernel takes a family for a 32-bit number and
/// does not look at the rest.
const FIRST: u32 = if cfg!(target_endian = "little") {
    16
} else {
    20
};

const VSOCK: u32 = libc::AF_VSOCK as u32;

/// One kind of program, and the numbers its system calls have.
struct Kind {
    /// `AUDIT_ARCH_…`.
    is: u32,
    sockets: [u32; 2],
    /// `socketcall`, if it has that.
    socketcall: Option<u32>,
    io_uring_setup: u32,
    /// `syslog`, which reads the kernel's log. The C library's is another one.
    syslog: u32,
    /// The bit that the x32 kind has in its numbers, which are x86-64's otherwise.
    x32: bool,
}

const X86_64: Kind = Kind {
    is: 0xc000_003e,
    sockets: [41, 53],
    socketcall: None,
    io_uring_setup: 425,
    syslog: 103,
    x32: true,
};
const I386: Kind = Kind {
    is: 0x4000_0003,
    sockets: [359, 360],
    socketcall: Some(102),
    io_uring_setup: 425,
    syslog: 103,
    x32: false,
};
const AARCH64: Kind = Kind {
    is: 0xc000_00b7,
    sockets: [198, 199],
    socketcall: None,
    io_uring_setup: 425,
    syslog: 116,
    x32: false,
};
const ARM: Kind = Kind {
    is: 0x4000_0028,
    sockets: [281, 288],
    socketcall: None,
    io_uring_setup: 425,
    syslog: 103,
    x32: false,
};

/// The calls of `socketcall` that make sockets: `SYS_SOCKET` and `SYS_SOCKETPAIR`.
const MAKES: [u32; 2] = [1, 8];

const X32: u32 = 0x4000_0000;

fn load(from: u32) -> sock_filter {
    statement(BPF_LD | BPF_W | BPF_ABS, from)
}

fn answer(what: u32) -> sock_filter {
    statement(BPF_RET | BPF_K, what)
}

fn refuse(error: i32) -> sock_filter {
    answer(SECCOMP_RET_ERRNO | error.unsigned_abs())
}

fn statement(code: u32, k: u32) -> sock_filter {
    sock_filter {
        code: code as u16,
        jt: 0,
        jf: 0,
        k,
    }
}

/// Goes on with the next if what was loaded is `k`, and else passes over `others`.
fn if_equal(k: u32, others: usize) -> sock_filter {
    sock_filter {
        jf: u8::try_from(others).expect("short"),
        ..statement(BPF_JMP | BPF_JEQ | BPF_K, k)
    }
}

/// `body`, only where what was loaded is `k`.
fn when(k: u32, body: Vec<sock_filter>) -> Vec<sock_filter> {
    let mut all = vec![if_equal(k, body.len())];
    all.extend(body);
    all
}

impl Kind {
    /// What this kind may not do goes before the rest, which it may.
    fn filter(&self, refused: Vec<sock_filter>) -> Vec<sock_filter> {
        let mut all = Vec::new();
        if self.x32 {
            all.push(load(NUMBER));
            all.push(statement(BPF_ALU | BPF_AND | BPF_K, X32));
            all.extend(when(X32, vec![refuse(libc::ENOSYS)]));
        }
        all.push(load(NUMBER));
        all.extend(refused);
        all.push(answer(SECCOMP_RET_ALLOW));
        all
    }

    fn vsock(&self) -> Vec<sock_filter> {
        let mut all = when(self.io_uring_setup, vec![refuse(libc::ENOSYS)]);
        let allow = answer(SECCOMP_RET_ALLOW);
        for socket in self.sockets {
            let mut body = vec![load(FIRST)];
            body.extend(when(VSOCK, vec![refuse(libc::EAFNOSUPPORT)]));
            body.push(allow);
            all.extend(when(socket, body));
        }
        if let Some(socketcall) = self.socketcall {
            let mut body = vec![load(FIRST)];
            for makes in MAKES {
                body.extend(when(makes, vec![refuse(libc::ENOSYS)]));
            }
            body.push(allow);
            all.extend(when(socketcall, body));
        }
        all
    }

    fn syslog(&self) -> Vec<sock_filter> {
        when(self.syslog, vec![refuse(libc::EPERM)])
    }
}

/// A filter for the programs that this processor runs, of what each kind is refused.
fn filter(refused: fn(&Kind) -> Vec<sock_filter>) -> Vec<sock_filter> {
    let kinds = if cfg!(target_arch = "x86_64") {
        [X86_64, I386]
    } else {
        [AARCH64, ARM]
    };
    let mut all = Vec::new();
    for kind in kinds {
        all.push(load(KIND));
        all.extend(when(kind.is, kind.filter(refused(&kind))));
    }
    // There are no others.
    all.push(refuse(libc::ENOSYS));
    all
}

/// The box's, against vsock.
pub fn against_vsock() -> Vec<sock_filter> {
    filter(Kind::vsock)
}

/// A machine's, against the kernel's log, as Docker has one for containers. The kernel is
/// not the machine's own, and where `dmesg_restrict` is off it shows its log to everybody.
pub fn against_log() -> Vec<sock_filter> {
    filter(Kind::syslog)
}

/// What the `tar` that copies volumes has no use for (ADR 0044, 2). It has the right to all
/// attributes of files, which Linux has under one name with much else
/// (`CAP_SYS_ADMIN`): with this it cannot make use of the rest.
pub fn against_leaving() -> Vec<sock_filter> {
    let own = own();
    // As a pipe answers it: `tar` asks whether it has a tape.
    let mut refused = when(number(libc::SYS_ioctl), vec![refuse(libc::ENOTTY)]);
    for socket in own.sockets {
        refused.extend(when(socket, vec![refuse(libc::EPERM)]));
    }
    without_ways_out(&own, refused)
}

/// The same for a program that needs sockets and what is asked of files (ADR 0040, 6), but none of
/// vsock.
pub fn against_leaving_with_sockets() -> Vec<sock_filter> {
    let own = own();
    let refused = own.vsock();
    without_ways_out(&own, refused)
}

fn own() -> Kind {
    if cfg!(target_arch = "x86_64") {
        X86_64
    } else {
        AARCH64
    }
}

fn number(call: libc::c_long) -> u32 {
    u32::try_from(call).expect("a small number")
}

/// `refused` and what leads out of a program's namespaces, or into another program.
fn without_ways_out(own: &Kind, mut refused: Vec<sock_filter>) -> Vec<sock_filter> {
    // `libc` does not have it for arm64.
    const KEXEC_FILE_LOAD: libc::c_long = if cfg!(target_arch = "x86_64") {
        320
    } else {
        294
    };
    const REFUSED: [libc::c_long; 41] = [
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_chroot,
        libc::SYS_open_tree,
        libc::SYS_move_mount,
        libc::SYS_fsopen,
        libc::SYS_fsconfig,
        libc::SYS_fsmount,
        libc::SYS_fspick,
        libc::SYS_mount_setattr,
        libc::SYS_open_by_handle_at,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_clone3,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_pidfd_getfd,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_keyctl,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_kexec_load,
        KEXEC_FILE_LOAD,
        libc::SYS_reboot,
        libc::SYS_swapon,
        libc::SYS_swapoff,
        libc::SYS_quotactl,
        libc::SYS_acct,
        libc::SYS_syslog,
        libc::SYS_sethostname,
        libc::SYS_setdomainname,
        libc::SYS_settimeofday,
        libc::SYS_clock_settime,
    ];
    for call in REFUSED {
        refused.extend(when(number(call), vec![refuse(libc::EPERM)]));
    }
    let mut all = vec![load(KIND)];
    all.extend(when(own.is, own.filter(refused)));
    // Nor any program of another kind.
    all.push(refuse(libc::ENOSYS));
    all
}

/// The ways to a socket of vsock that are open to this program, which is to be none in the
/// box (`hidecore-guest vsock-ways`).
pub fn ways() -> std::process::ExitCode {
    let mut open = 0;
    for (way, result) in crate::sys::vsock_ways() {
        match result {
            Ok(()) => {
                open += 1;
                println!("OPEN    {way}");
            }
            Err(error) => println!("refused {way}: {error}"),
        }
    }
    std::process::ExitCode::from(open)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_way_leads_to_vsock() {
        // The filter holds for this thread and those it starts, for good.
        let tried = std::thread::spawn(|| {
            crate::sys::filter_calls(&against_vsock(), true).expect("filters");
            let others = std::net::TcpListener::bind("127.0.0.1:0").is_ok()
                && std::os::unix::net::UnixStream::pair().is_ok();
            (crate::sys::vsock_ways(), others)
        });
        let (ways, others) = tried.join().expect("runs");
        assert!(others, "it refuses more than it is to");
        for (way, result) in ways {
            assert!(result.is_err(), "{way} is open");
        }
    }

    #[test]
    fn no_way_leads_to_the_log() {
        let tried = std::thread::spawn(|| {
            crate::sys::filter_calls(&against_log(), true).expect("filters");
            crate::sys::log_ways()
        });
        for (way, result) in tried.join().expect("runs") {
            let error = result.expect_err(way).raw_os_error();
            // Where the kernel has no 32-bit programs, or no x32, it says so itself.
            assert!(
                matches!(error, Some(libc::EPERM | libc::ENOSYS)),
                "{way}: {error:?}"
            );
        }
    }

    #[test]
    fn sockets_and_nothing_that_leads_out() {
        let tried = std::thread::spawn(|| {
            crate::sys::filter_calls(&against_leaving_with_sockets(), true).expect("filters");
            let pair = std::os::unix::net::UnixStream::pair().expect("sockets");
            let waiting = rustix::io::ioctl_fionread(&pair.0).expect("asks how much is there");
            let kind = rustix::net::AddressFamily::VSOCK;
            let vsock = rustix::net::socket(kind, rustix::net::SocketType::STREAM, None);
            let folder = rustix::mount::unmount("/", rustix::mount::UnmountFlags::DETACH);
            (waiting, vsock.map(drop), folder)
        });
        let (waiting, vsock, folder) = tried.join().expect("runs");
        assert_eq!(waiting, 0);
        assert_eq!(vsock, Err(rustix::io::Errno::AFNOSUPPORT));
        assert_eq!(folder, Err(rustix::io::Errno::PERM));
    }

    #[test]
    fn it_is_short_enough() {
        // A jump is a byte, and the kernel takes 4,096.
        assert!(against_vsock().len() < 100);
        assert!(against_log().len() < 100);
        assert!(against_leaving().len() < 200);
        assert!(against_leaving_with_sockets().len() < 200);
    }
}
