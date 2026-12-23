//! What a program says of itself.

use std::io;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};

use super::handle::{wide, worked};

/// The version in a program's file, whose four numbers Windows shows with it.
pub fn version_of(program: &Path) -> io::Result<[u16; 4]> {
    let file = wide(program);
    // SAFETY: the name ends in zero and is there until the call is over.
    let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), null_mut()) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    // In words of four bytes, as what is read out of it below.
    let mut all = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: as above, and the call writes no more than `size` bytes, which there are.
    worked(unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, all.as_mut_ptr().cast()) })?;
    let root = wide("\\");
    let mut found = null_mut();
    let mut length = 0;
    // SAFETY: it is what the call above wrote, and the name ends in zero. What comes back
    // points into it.
    worked(unsafe {
        VerQueryValueW(
            all.as_ptr().cast(),
            root.as_ptr(),
            &raw mut found,
            &raw mut length,
        )
    })?;
    if found.is_null() || (length as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return Err(io::Error::other("the program has no version"));
    }
    // SAFETY: so many bytes are there, as long as `all` is.
    let info = unsafe { found.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    let (high, low) = (info.dwFileVersionMS, info.dwFileVersionLS);
    Ok([high >> 16, high & 0xffff, low >> 16, low & 0xffff].map(|part| part as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_programs_have_one() {
        let windows = std::env::var_os("SystemRoot").unwrap();
        let program = Path::new(&windows).join("System32").join("where.exe");
        assert!(version_of(&program).unwrap()[0] >= 6);
        assert!(version_of(&Path::new(&windows).join("win.ini")).is_err());
        assert!(version_of(Path::new("C:\\nowhere.exe")).is_err());
    }
}
