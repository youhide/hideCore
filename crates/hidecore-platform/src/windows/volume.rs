//! What a drive can do, and which file on it one is.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FileIdInfo, GetDiskFreeSpaceExW,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetVolumeInformationW,
    GetVolumePathNameW,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

use super::handle::{wide, worked};
use crate::files::Identity;

/// Whether the drive that a path is on keeps who may open a file. exFAT does not: there
/// everybody may.
pub fn keeps_rights(path: &Path) -> io::Result<bool> {
    let path = wide(std::path::absolute(path)?);
    // The root is no longer than the path, but for the backslash that it ends with.
    let mut root = vec![0; path.len() + 1];
    let length = u32::try_from(root.len()).map_err(io::Error::other)?;
    let mut can = 0;
    // SAFETY: both names end with a zero, the buffer is as long as is said, and what is not
    // asked for may be left out.
    unsafe {
        worked(GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), length))?;
        worked(GetVolumeInformationW(
            root.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &raw mut can,
            null_mut(),
            0,
        ))?;
    }
    Ok(can & FILE_PERSISTENT_ACLS != 0)
}

/// Bytes that the user may still fill on the drive that has the folder `path`.
pub fn free_space(path: &Path) -> io::Result<u64> {
    space(path).map(|(free, _)| free)
}

/// The same, and how many the user may have there in all.
pub fn space(path: &Path) -> io::Result<(u64, u64)> {
    let path = wide(std::path::absolute(path)?);
    let (mut free, mut whole) = (0, 0);
    // SAFETY: the name ends with a zero, the answers live until the call is over, and what is
    // not asked for may be left out.
    unsafe {
        worked(GetDiskFreeSpaceExW(
            path.as_ptr(),
            &raw mut free,
            &raw mut whole,
            null_mut(),
        ))?;
    }
    Ok((free, whole))
}

/// Which file it is: of which drive, and of the files there. Another one that takes its name
/// is another, though Windows may give that one its time.
pub fn identity(file: &File) -> io::Result<Identity> {
    let mut whole = FILE_ID_INFO::default();
    // SAFETY: the file is open, and the answer, of this size, lives until the call is over.
    let result = unsafe {
        worked(GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut whole).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ))
    };
    if result.is_ok() {
        let number = u128::from_le_bytes(whole.FileId.Identifier);
        return Ok((
            whole.VolumeSerialNumber,
            [(number >> 64) as u64, number as u64],
        ));
    }
    // FAT and exFAT have no such answer, and numbers that are short enough for the older one.
    // On ReFS that one would not be the only file with its number.
    let mut found = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open, and the answer lives until the call is over.
    unsafe {
        worked(GetFileInformationByHandle(
            file.as_raw_handle(),
            &raw mut found,
        ))?;
    }
    let index = u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow);
    Ok((found.dwVolumeSerialNumber.into(), [0, index]))
}
