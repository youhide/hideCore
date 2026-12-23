//! Who runs this process, and what is only theirs.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null_mut, read_unaligned};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::handle::{Local, wide, worked};

/// The user, as the system writes it: `S-1-5-21-…`.
pub fn id() -> io::Result<&'static str> {
    static ID: OnceLock<String> = OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(id);
    }
    let id = ask()?;
    Ok(ID.get_or_init(|| id))
}

fn ask() -> io::Result<String> {
    // SAFETY: the token is ours alone once it is there. The buffer has as many bytes as
    // the system asks for, and what it writes there begins with a `TOKEN_USER`, whose
    // SID is in the buffer too.
    unsafe {
        let mut token = null_mut();
        worked(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size);
        let mut buffer = vec![0u8; size as usize];
        worked(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
        if buffer.len() < size_of::<TOKEN_USER>() {
            return Err(io::Error::other("Windows does not say who the user is"));
        }
        let user: TOKEN_USER = read_unaligned(buffer.as_ptr().cast());
        written(user.User.Sid)
    }
}

/// # Safety
///
/// `sid` has to lead to one.
unsafe fn written(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: what comes back is a string that ends with a zero, to be freed by us.
    unsafe {
        worked(ConvertSidToStringSidW(sid, &mut text))?;
        let _freed = Local(text.cast());
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let text = std::slice::from_raw_parts(text, len);
        String::from_utf16(text).map_err(io::Error::other)
    }
}

/// The rights of something new that belongs to the user, and that nobody else opens:
/// also not who else has an account here, which a pipe lets read by itself.
pub struct Private {
    attributes: SECURITY_ATTRIBUTES,
    _descriptor: Local,
}

/// The rights that `text` writes down, as the system has them.
pub fn descriptor(text: &str) -> io::Result<Local> {
    let text = wide(text);
    let mut descriptor = null_mut();
    // SAFETY: the text ends with a zero, and the descriptor is ours to free.
    unsafe {
        worked(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ))?;
    }
    Ok(Local(descriptor))
}

impl Private {
    pub fn new() -> io::Result<Self> {
        let id = id()?;
        let descriptor = descriptor(&format!("O:{id}D:P(A;;FA;;;{id})"))?;
        Ok(Self {
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: 0,
            },
            _descriptor: descriptor,
        })
    }

    /// For a call, while `self` lives.
    pub fn attributes(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attributes
    }
}

/// Whether what a handle leads to belongs to the user.
pub fn owns(handle: BorrowedHandle) -> io::Result<bool> {
    owns_one(handle, SE_KERNEL_OBJECT)
}

/// As [`owns`], of a file or a folder.
pub fn owns_file(file: &File) -> io::Result<bool> {
    owns_one(file.as_handle(), SE_FILE_OBJECT)
}

fn owns_one(handle: BorrowedHandle, kind: SE_OBJECT_TYPE) -> io::Result<bool> {
    let (mut owner, mut descriptor) = (null_mut(), null_mut());
    // SAFETY: `owner` leads into the descriptor, which is freed after its use.
    unsafe {
        let result = GetSecurityInfo(
            handle.as_raw_handle(),
            kind,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result.cast_signed()));
        }
        let _freed = Local(descriptor);
        Ok(!owner.is_null() && written(owner)? == id()?)
    }
}
