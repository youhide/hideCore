//! What this process holds.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawSocket, AsSocket, IntoRawHandle};

use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, setsockopt};
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

use super::handle::worked;

/// Has everything that this process says of errors go to a file, until it ends.
pub fn write_errors_to(file: File) -> io::Result<()> {
    // SAFETY: the handle is open, and stays so: nobody has it any more that would close it.
    worked(unsafe { SetStdHandle(STD_ERROR_HANDLE, file.into_raw_handle()) })
}

/// Lets nobody else have the port that a socket gets, not even who asks to share it. To
/// be called before.
pub fn hold_alone(socket: &impl AsSocket) -> io::Result<()> {
    let on = 1i32;
    // SAFETY: the option is a number of this size, which is there until the call is over.
    let result = unsafe {
        setsockopt(
            socket.as_socket().as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&raw const on).cast(),
            size_of::<i32>() as i32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        // Winsock's own errors have the same numbers.
        Err(io::Error::last_os_error())
    }
}
