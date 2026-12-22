//! What a VM costs the Mac. Virtualization.framework runs each VM in a process
//! of its own and says nothing about it: it is found by the disk it has open.

use std::ffi::c_int;
use std::mem::{MaybeUninit, size_of};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use libc::{proc_fdinfo, rusage_info_v4, vnode_info};
use mach2::mach_time;

/// How the program of every VM's process ends, whatever app it belongs to.
const VM_PROGRAM: &[u8] = b"/com.apple.Virtualization.VirtualMachine";

// From `sys/proc_info.h`, which the libc crate has only in part.
const PROC_UID_ONLY: u32 = 4;
const PROC_PIDFDVNODEINFO: c_int = 1;

#[repr(C)]
struct VnodeFdInfo {
    /// `proc_fileinfo`: how the file was opened.
    file: [u64; 3],
    vnode: vnode_info,
}

/// What a process uses, as Activity Monitor counts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    /// Bytes: its footprint, what macOS would get back if it ended.
    pub memory: u64,
    /// Processor time, since it started.
    pub cpu: Duration,
}

/// The process of the VM that has `disk` open, among this user's. Takes a few
/// milliseconds.
pub fn vm_process(disk: &Path) -> Option<i32> {
    let disk = std::fs::metadata(disk).ok()?;
    let user = unsafe { libc::getuid() };
    // Far more than a user's processes: macOS allows a few thousand.
    let pids = list::<i32>(16 * 1024, |buffer, size| unsafe {
        libc::proc_listpids(PROC_UID_ONLY, user, buffer, size)
    });
    pids.into_iter()
        .find(|&pid| is_vm(pid) && has_open(pid, disk.dev(), disk.ino()))
}

/// What process `pid` uses. `None` when it has ended.
pub fn usage(pid: i32) -> Option<Usage> {
    let mut info = MaybeUninit::<rusage_info_v4>::zeroed();
    let failed =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, info.as_mut_ptr().cast()) };
    if failed != 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    Some(Usage {
        memory: info.ri_phys_footprint,
        cpu: ticks(info.ri_user_time + info.ri_system_time),
    })
}

fn is_vm(pid: i32) -> bool {
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    usize::try_from(length).is_ok_and(|length| path[..length].ends_with(VM_PROGRAM))
}

fn has_open(pid: i32, device: u64, inode: u64) -> bool {
    let files = list::<proc_fdinfo>(4096, |buffer, size| unsafe {
        libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, buffer, size)
    });
    files
        .into_iter()
        .filter(|file| file.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        .any(|file| {
            let mut info = MaybeUninit::<VnodeFdInfo>::zeroed();
            let size = size_of::<VnodeFdInfo>() as c_int;
            let got = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    file.proc_fd,
                    PROC_PIDFDVNODEINFO,
                    info.as_mut_ptr().cast(),
                    size,
                )
            };
            // Closed since they were listed.
            if got != size {
                return false;
            }
            let stat = unsafe { info.assume_init() }.vnode.vi_stat;
            u64::from(stat.vst_dev) == device && stat.vst_ino == inode
        })
}

/// Up to `most` entries from a call that fills a buffer and returns how many
/// bytes it wrote.
fn list<T>(most: usize, call: impl FnOnce(*mut libc::c_void, c_int) -> c_int) -> Vec<T> {
    let mut entries = Vec::<T>::with_capacity(most);
    let size = c_int::try_from(most * size_of::<T>()).expect("a small buffer");
    let written = usize::try_from(call(entries.as_mut_ptr().cast(), size)).unwrap_or(0);
    // The kernel wrote that many, plain numbers all of them.
    unsafe { entries.set_len((written / size_of::<T>()).min(most)) };
    entries
}

/// The kernel counts in ticks of its clock: a nanosecond on Intel, about 42 on
/// Apple silicon.
fn ticks(count: u64) -> Duration {
    static TICK: OnceLock<(u64, u64)> = OnceLock::new();
    let (numerator, denominator) = *TICK.get_or_init(|| {
        let mut tick = mach_time::mach_timebase_info { numer: 0, denom: 0 };
        let failed = unsafe { mach_time::mach_timebase_info(&raw mut tick) };
        match (failed, tick.denom) {
            (0, 1..) => (tick.numer.into(), tick.denom.into()),
            _ => (1, 1),
        }
    });
    let nanos = u128::from(count) * u128::from(numerator) / u128::from(denominator);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn its_own_use_grows_with_what_it_does() {
        let pid = i32::try_from(std::process::id()).expect("a pid");
        let before = usage(pid).expect("it runs");
        let begin = Instant::now();
        let mut block = Vec::new();
        while usage(pid).expect("it runs").cpu < before.cpu + Duration::from_millis(50) {
            block.extend((0..1 << 20).map(|byte| byte as u8));
            assert!(begin.elapsed() < Duration::from_secs(60), "no time counted");
        }
        let after = usage(pid).expect("it runs");
        assert!(after.memory > 1 << 20, "{after:?}");
        assert!(block.len() > 1 << 19);
        assert_eq!(usage(i32::MAX), None);
    }

    #[test]
    fn finds_who_has_a_file_open() {
        let path = std::env::current_exe().expect("this program");
        let file = std::fs::File::open(&path).expect("opens");
        let info = file.metadata().expect("reads");
        let pid = i32::try_from(std::process::id()).expect("a pid");
        assert!(has_open(pid, info.dev(), info.ino()));
        drop(file);
        assert!(!has_open(pid, info.dev(), info.ino()));
        assert!(!is_vm(pid));
        assert_eq!(vm_process(&path), None);
    }
}
