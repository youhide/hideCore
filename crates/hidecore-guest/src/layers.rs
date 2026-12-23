//! The files of an image: its layers over one another, mounted where nobody sees it.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{Mode, OFlags, open};
use rustix::io::Errno;
use rustix::mount::{
    FsMountFlags, FsOpenFlags, MountAttrFlags, MountFlags, MountPropagationFlags, fsconfig_create,
    fsconfig_set_flag, fsconfig_set_string, fsmount, fsopen, mount, mount_change,
};
use rustix::thread::UnshareFlags;

/// What the kernel takes of a mount's options: a page, with the zero at its end.
const LONGEST: usize = 4095;

/// The folder that these show, read-only, the uppermost first. It goes with what is
/// returned.
pub(crate) fn over_one_another(layers: &[PathBuf]) -> io::Result<OwnedFd> {
    match one_by_one(layers) {
        // Linux takes them so since 6.7. Until 6.4 it says no only at the end.
        Err(Errno::INVAL) => together(layers),
        result => Ok(result?),
    }
}

fn one_by_one(layers: &[PathBuf]) -> Result<OwnedFd, Errno> {
    let overlay = fsopen("overlay", FsOpenFlags::FSOPEN_CLOEXEC)?;
    for layer in layers {
        fsconfig_set_string(&overlay, "lowerdir+", layer)?;
    }
    fsconfig_set_flag(&overlay, "ro")?;
    fsconfig_create(&overlay)?;
    let attributes = MountAttrFlags::MOUNT_ATTR_RDONLY
        | MountAttrFlags::MOUNT_ATTR_NODEV
        | MountAttrFlags::MOUNT_ATTR_NOSUID
        | MountAttrFlags::MOUNT_ATTR_NOEXEC;
    fsmount(&overlay, FsMountFlags::FSMOUNT_CLOEXEC, attributes)
}

/// All in one option, by their paths from a folder that they share: whole, those of an
/// image with many would not fit.
fn together(layers: &[PathBuf]) -> io::Result<OwnedFd> {
    let shared = shared(layers).ok_or_else(|| io::Error::other("its layers are nowhere"))?;
    let option = option(&shared, layers)?;
    // On a thread of its own, among mounts of its own: both go when it ends, and what is
    // open stays.
    let mounted = std::thread::scope(|scope| {
        let work = || {
            crate::sys::unshare(UnshareFlags::NEWNS)?;
            let private = MountPropagationFlags::PRIVATE | MountPropagationFlags::REC;
            mount_change("/", private)?;
            rustix::process::chdir(&shared)?;
            let flags =
                MountFlags::RDONLY | MountFlags::NODEV | MountFlags::NOSUID | MountFlags::NOEXEC;
            mount("overlay", &shared, "overlay", flags, option.as_c_str())?;
            let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
            Ok(open(&shared, folder, Mode::empty())?)
        };
        scope.spawn(work).join()
    });
    mounted.unwrap_or_else(|_| Err(io::Error::other("the mount broke")))
}

/// The deepest folder that all of them are in.
fn shared(layers: &[PathBuf]) -> Option<PathBuf> {
    let (first, others) = layers.split_first()?;
    let has_all = |folder: &&Path| others.iter().all(|layer| layer.starts_with(folder));
    let shared = first.parent()?.ancestors().find(has_all)?;
    Some(shared.to_owned())
}

fn option(shared: &Path, layers: &[PathBuf]) -> io::Result<std::ffi::CString> {
    let mut option = String::from("lowerdir=");
    for (number, layer) in layers.iter().enumerate() {
        let path = layer.strip_prefix(shared).ok();
        let path = path.filter(|path| {
            path.components()
                .all(|one| matches!(one, Component::Normal(_)))
        });
        // These mean something else there.
        let path = path.and_then(Path::to_str);
        let path = path.filter(|path| !path.is_empty() && !path.contains([':', ',', '\\']));
        let path = path.ok_or_else(|| {
            io::Error::other(format!("{} is no place for a layer", layer.display()))
        })?;
        if number > 0 {
            option.push(':');
        }
        option.push_str(path);
    }
    if option.len() > LONGEST {
        return Err(io::Error::other(format!(
            "its {} layers are too many for this Linux: 6.7 and later take them",
            layers.len()
        )));
    }
    Ok(std::ffi::CString::new(option)?)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn layers(top: &Path, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|number| top.join(number.to_string()).join("fs"))
            .collect()
    }

    #[test]
    fn many_layers_fit_by_their_short_paths() {
        let top = Path::new("/var/lib/containerd/io.containerd.snapshotter.v1.overlayfs/snapshots");
        // As many as Docker lets an image have.
        let layers = layers(top, 128);
        assert_eq!(shared(&layers).as_deref(), Some(top));
        let option = option(top, &layers).unwrap();
        let option = option.to_str().unwrap();
        assert!(option.starts_with("lowerdir=0/fs:1/fs:") && option.ends_with(":127/fs"));
        assert!(option.len() < LONGEST);
    }

    #[test]
    fn what_does_not_fit_is_said() {
        let top = Path::new("/a");
        let many = option(top, &layers(top, 1000)).unwrap_err().to_string();
        assert!(many.contains("1000 layers are too many"), "{many}");
        for odd in ["/a/x:y", "/a/x,y", "/a/x\\y", "/b/x", "/a"] {
            let odd = option(top, &[odd.into()]).unwrap_err().to_string();
            assert!(odd.ends_with("no place for a layer"), "{odd}");
        }
        assert_eq!(shared(&[]), None);
    }

    /// Mounts need root. The test program is started again as that of a user namespace,
    /// where the system lets a user have one.
    #[test]
    fn both_ways_show_the_same() {
        const AGAIN: &str = "HIDECORE_LAYERS_AGAIN";
        if std::env::var_os(AGAIN).is_none() {
            let name = "layers::tests::both_ways_show_the_same";
            let again = std::process::Command::new("unshare")
                .args(["--user", "--map-root-user", "--mount"])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(AGAIN, "1")
                .output();
            let ran = again.map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
            let ran = ran.unwrap_or_default();
            if ran.contains("running 1 test") {
                assert!(ran.contains("test result: ok"), "{ran}");
            } else {
                assert!(std::env::var_os("HIDECORE_MUST").is_none(), "no namespaces");
            }
            return;
        }
        let top = tempfile::tempdir().unwrap();
        // More than fit in one string of fsconfig's, by their short paths too.
        let layers = layers(top.path(), 60);
        for (number, layer) in layers.iter().enumerate() {
            fs::create_dir_all(layer).unwrap();
            fs::write(layer.join(format!("only-{number}")), "").unwrap();
            fs::write(layer.join("all"), number.to_string()).unwrap();
        }
        let look = |root: OwnedFd| {
            use std::os::fd::AsRawFd;
            let root = PathBuf::from(format!("/proc/self/fd/{}", root.as_raw_fd()));
            assert_eq!(fs::read_dir(&root).unwrap().count(), 61);
            assert_eq!(fs::read_to_string(root.join("all")).unwrap(), "0");
            assert!(fs::write(root.join("new"), "").is_err());
        };
        look(together(&layers).unwrap());
        look(over_one_another(&layers).unwrap());
        // Nothing of it stays among the mounts.
        assert_eq!(fs::read_dir(top.path()).unwrap().count(), 60);
    }
}
