//! Files and folders that only the user opens.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, SetKernelObjectSecurity,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};

use super::handle::{Local, wide, worked};
use super::user::{self, Private, descriptor};

/// Makes a new file, to write to, that nobody else could open at any time.
pub fn new_file(path: &Path) -> io::Result<File> {
    let private = Private::new()?;
    let name = wide(std::path::absolute(path)?);
    // SAFETY: the name ends with a zero, the attributes live until the call is over, and
    // the handle is new, and ours alone.
    unsafe {
        let file = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            private.attributes(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(file).into())
    }
}

/// Makes a file or a folder that is there the user's, and nobody else's to open. What is
/// made in the folder from then on is so too. Says whether that had to be done.
pub fn only_users(path: &Path) -> io::Result<bool> {
    let open = |access| {
        OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    };
    let id = user::id()?;
    let file = open(READ_CONTROL)?;
    let heirs = if file.metadata().or_else(|_| path.metadata())?.is_dir() {
        "OICI"
    } else {
        ""
    };
    let wanted = descriptor(&format!("O:{id}D:P(A;{heirs};FA;;;{id})"))?;
    // As the system writes both, which has names of its own for some users.
    if rights(&file)? == written(&wanted)? {
        return Ok(false);
    }
    drop(file);
    // Its owner may always say who opens it, and takes no right to stay the owner.
    let set = |access, what| {
        let file = open(access)?;
        // SAFETY: the file is open, and the descriptor there until the call is over.
        unsafe {
            worked(SetKernelObjectSecurity(
                file.as_raw_handle(),
                what,
                wanted.0,
            ))
        }
    };
    set(WRITE_DAC, DACL_SECURITY_INFORMATION)?;
    if !user::owns_file(&open(READ_CONTROL)?)? {
        set(WRITE_OWNER, OWNER_SECURITY_INFORMATION)?;
    }
    Ok(true)
}

/// Who owns a file, and who may do what with it.
fn rights(file: &File) -> io::Result<String> {
    let mut descriptor = null_mut();
    // SAFETY: the file is open, and what is not asked for may be left out.
    let result = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result.cast_signed()));
    }
    // The system says of some that it worked their rights out by itself.
    Ok(written(&Local(descriptor))?.replace("D:PAI(", "D:P("))
}

/// A descriptor as the system writes it.
fn written(descriptor: &Local) -> io::Result<String> {
    let (mut text, mut len) = (null_mut(), 0);
    // SAFETY: the descriptor is there, and the answer is freed once it was read.
    unsafe {
        worked(ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut text,
            &mut len,
        ))?;
        let _text = Local(text.cast::<c_void>());
        let text = std::slice::from_raw_parts(text, len as usize);
        let text = String::from_utf16_lossy(text);
        Ok(text.trim_end_matches('\0').to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use super::*;

    fn of(path: &Path) -> String {
        let mut options = OpenOptions::new();
        options.access_mode(READ_CONTROL);
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        rights(&options.open(path).unwrap()).unwrap()
    }

    fn alone(heirs: &str) -> String {
        let id = user::id().unwrap();
        written(&descriptor(&format!("O:{id}D:P(A;{heirs};FA;;;{id})")).unwrap()).unwrap()
    }

    /// Lets everybody read it.
    fn open_to_all(path: &Path) {
        let everybody = descriptor("D:(A;;FR;;;WD)(A;;FA;;;OW)").unwrap();
        let mut options = OpenOptions::new();
        options.access_mode(WRITE_DAC);
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        let file = options.open(path).unwrap();
        // SAFETY: as above.
        unsafe {
            worked(SetKernelObjectSecurity(
                file.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                everybody.0,
            ))
            .unwrap();
        }
    }

    #[test]
    fn a_new_file_is_the_users_alone_from_the_start() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("key");
        let mut file = new_file(&path).unwrap();
        assert_eq!(of(&path), alone(""));
        file.write_all(b"secret").unwrap();
        drop(file);
        assert_eq!(fs::read(&path).unwrap(), b"secret");
        assert!(!only_users(&path).unwrap());
        // Not over one that is there, and with its rights under another name.
        let again = new_file(&path).unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        let other = folder.path().join("other");
        fs::write(&other, "").unwrap();
        fs::rename(&path, &other).unwrap();
        assert_eq!(of(&other), alone(""));
    }

    #[test]
    fn what_others_can_read_is_put_right() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("key");
        fs::write(&path, "secret").unwrap();
        open_to_all(&path);
        assert!(of(&path).contains(";;;WD)"), "{}", of(&path));
        assert!(only_users(&path).unwrap());
        assert_eq!(of(&path), alone(""));
        assert!(!only_users(&path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"secret");

        let inner = folder.path().join("ssh");
        fs::create_dir(&inner).unwrap();
        assert!(only_users(&inner).unwrap());
        assert_eq!(of(&inner), alone("OICI"));
        assert!(!only_users(&inner).unwrap());
        fs::write(inner.join("one"), "").unwrap();
        let id = alone("");
        let id = &id[id.rfind(';').unwrap()..];
        let one = of(&inner.join("one"));
        assert!(
            one.matches("(A;").count() == 1 && one.ends_with(id),
            "{one}"
        );
        let gone = only_users(&folder.path().join("gone")).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
    }
}
