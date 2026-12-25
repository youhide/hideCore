//! What the compositor gives up before it hears anybody.

use std::path::Path;

use rustix::io::Result;
use rustix::process::{Resource, Rlimit, chdir, chroot, getrlimit, setrlimit};
use rustix::thread::{
    Gid, Uid, UnshareFlags, set_no_new_privs, set_thread_gid, set_thread_groups, set_thread_uid,
};

/// The folder is all that there is from here on, and there is no network. Needs root.
pub fn enter(folder: &Path) -> Result<()> {
    chroot(folder)?;
    chdir("/")?;
    #[allow(
        deprecated,
        reason = "only a table of open files that is not shared makes it unsafe"
    )]
    rustix::thread::unshare(UnshareFlags::NEWNET | UnshareFlags::NEWIPC)
}

/// Nobody from here on, for good. The folder stays root's. Only while there is one thread: the
/// kernel changes just that one.
pub fn become_user(user: u32) -> Result<()> {
    set_thread_groups(&[])?;
    set_thread_gid(Gid::from_raw(user))?;
    set_thread_uid(Uid::from_raw(user))?;
    set_no_new_privs(true)
}

/// Each pool of a program's is a file, and each program is one.
pub fn have_many_files() -> Result<()> {
    let most = getrlimit(Resource::Nofile).maximum;
    let limit = Rlimit {
        current: most,
        maximum: most,
    };
    setrlimit(Resource::Nofile, limit)
}
