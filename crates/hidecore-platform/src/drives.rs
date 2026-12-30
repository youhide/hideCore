//! The drives of this computer, for a copy of something large.

use std::path::PathBuf;

use sysinfo::{DiskRefreshKind, Disks};

/// A drive that stays where it is, and can be written to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub root: PathBuf,
    /// In bytes, for this user.
    pub free: u64,
    /// Not so on FAT, whose files end at 4 GB.
    pub is_for_large_files: bool,
    /// Whether it keeps who may open a file. Where it does not, everybody may.
    pub keeps_rights: bool,
}

/// Those of now. A disk that sleeps wakes up for it.
pub fn drives() -> Vec<Drive> {
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage());
    disks
        .iter()
        .flat_map(|disks| disks.iter())
        .filter(|disk| !disk.is_removable() && !disk.is_read_only())
        .map(|disk| {
            let system = disk.file_system().to_string_lossy().to_lowercase();
            Drive {
                root: disk.mount_point().to_owned(),
                free: disk.available_space(),
                is_for_large_files: !system.contains("fat") || system == "exfat",
                keeps_rights: crate::files::keeps_rights(disk.mount_point()).unwrap_or(false),
            }
        })
        .collect()
}

/// What is free for this user and how much there is at all, in bytes, on the drive that has
/// `path`. `None` where nobody says.
#[cfg(windows)]
pub fn space(path: &std::path::Path) -> Option<(u64, u64)> {
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage());
    disks
        .iter()
        .flat_map(|disks| disks.iter())
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| (disk.available_space(), disk.total_space()))
}

/// Each address of the computer's interfaces, with the bits of it that are the network's.
#[cfg(windows)]
pub fn addresses() -> std::io::Result<Vec<(std::net::IpAddr, u8)>> {
    let all = sysinfo::Networks::new_with_refreshed_list().map_err(std::io::Error::other)?;
    let addresses = all.values().flat_map(|one| one.ip_networks());
    Ok(addresses.map(|one| (one.addr, one.prefix)).collect())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_system_s_drive_is_one() {
        let system = std::env::var("SystemDrive").unwrap();
        let drives = drives();
        let own = drives
            .iter()
            .find(|drive| drive.root.to_string_lossy().starts_with(&system));
        assert!(own.is_some_and(|own| own.free > 0 && own.is_for_large_files && own.keeps_rights));
    }
}
