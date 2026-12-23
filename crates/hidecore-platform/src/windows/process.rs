//! What this process holds.

use std::fs::File;
use std::io;
use std::os::windows::io::{
    AsRawHandle, AsRawSocket, AsSocket, FromRawHandle, IntoRawHandle, OwnedHandle,
};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, setsockopt};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentThreadId, OpenThread, THREAD_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

use super::handle::{wide, worked};

/// Has everything that this process says of errors go to a file, until it ends.
pub fn write_errors_to(file: File) -> io::Result<()> {
    // SAFETY: the handle is open, and stays so: nobody has it any more that would close it.
    worked(unsafe { SetStdHandle(STD_ERROR_HANDLE, file.into_raw_handle()) })
}

/// Has a program of the console open no window for itself, whoever starts it.
pub fn without_window(command: &mut Command) -> &mut Command {
    command.creation_flags(CREATE_NO_WINDOW)
}

/// Starts a program that outlives this one and its terminal, without a window.
///
/// Whoever reads what this process says waits for the end of everybody who could still
/// say something there, so the new one does not get to know of it.
pub fn start_apart(command: &mut Command) -> io::Result<Child> {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: the handle is this process's own, or none, which the call refuses.
        // Programs that are started later still get a copy of it as theirs.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
    command.creation_flags(CREATE_NO_WINDOW).spawn()
}

/// A thread, which may be waiting for what a file or a pipe has to say.
pub struct Waiting(OwnedHandle);

impl Waiting {
    /// The one that calls this.
    pub fn here() -> io::Result<Self> {
        // SAFETY: a new handle, ours alone.
        unsafe {
            let thread = OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId());
            if thread.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(OwnedHandle::from_raw_handle(thread)))
        }
    }

    /// If it is waiting, it gets an error instead.
    pub fn give_up(&self) {
        // SAFETY: the handle is open as long as `self`.
        unsafe { CancelSynchronousIo(self.0.as_raw_handle()) };
    }
}

/// Has the programs that run hear that the user's environment changed: the desktop hands it
/// to those that it opens from then on.
pub fn tell_of_environment() {
    let what = wide("Environment");
    // SAFETY: the text is there until the call is over, which waits a second at most for
    // each program. What they make of it is theirs.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            null_mut(),
        )
    };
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
