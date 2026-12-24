//! Programs that go on without who started them.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null;

use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_FAILED, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, WaitForSingleObject,
};

use super::handle::{wide, worked};
use super::pseudo::{Attributes, command_line, environment};

/// A program that was started, whose end one may wait for.
pub struct Child(OwnedHandle);

impl Child {
    pub(super) fn new(process: OwnedHandle) -> Self {
        Self(process)
    }

    /// Waits for its end, and returns its exit code.
    pub fn wait(&self) -> io::Result<u32> {
        self.ended_within(INFINITE)?
            .ok_or_else(|| io::Error::other("the program did not end"))
    }

    /// Its exit code, if it ended.
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        self.ended_within(0)
    }

    fn ended_within(&self, milliseconds: u32) -> io::Result<Option<u32>> {
        let mut code = 0;
        // SAFETY: the handle is open as long as `self`.
        unsafe {
            match WaitForSingleObject(self.0.as_raw_handle(), milliseconds) {
                WAIT_OBJECT_0 => {}
                WAIT_FAILED => return Err(io::Error::last_os_error()),
                _ => return Ok(None),
            }
            worked(GetExitCodeProcess(self.0.as_raw_handle(), &mut code))?;
        }
        Ok(Some(code))
    }
}

/// Starts a program in `folder` that outlives this one and its terminal, without a window.
/// It has nothing to read, and what it says goes nowhere, but for its errors to `errors`.
///
/// Whoever reads what this process says waits for the end of everybody who could still say
/// something there. Rust hands on every handle that this process was given to hand on, and a
/// shell may have given it more than the three that it uses: this one gets its own, and no
/// others.
pub fn start_apart(
    program: &Path,
    args: &[&OsStr],
    folder: &Path,
    errors: Option<File>,
) -> io::Result<Child> {
    let nothing = OpenOptions::new().read(true).write(true).open("NUL")?;
    let nowhere = nothing.as_raw_handle();
    let mut handles: Vec<HANDLE> = vec![nowhere];
    handles.extend(errors.as_ref().map(AsRawHandle::as_raw_handle));
    for handle in &handles {
        // SAFETY: the file is open until the program has started.
        worked(unsafe { SetHandleInformation(*handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
    }
    let attributes = Attributes::new(
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        handles.as_ptr().cast(),
        size_of_val(handles.as_slice()),
    )?;

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = nowhere;
    startup.StartupInfo.hStdOutput = nowhere;
    startup.StartupInfo.hStdError = handles[handles.len() - 1];
    startup.lpAttributeList = attributes.list();
    let mut line = command_line(program, args);
    let environment = environment(Vec::new());
    let (program, folder) = (wide(program), wide(folder));
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: the texts end with a zero, the environment with two, and all are there until the
    // call is over, as are the handles and their list. Both handles are new, and ours alone.
    unsafe {
        worked(CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            environment.as_ptr().cast(),
            folder.as_ptr(),
            (&raw const startup).cast(),
            &mut process,
        ))?;
        drop(OwnedHandle::from_raw_handle(process.hThread));
        Ok(Child(OwnedHandle::from_raw_handle(process.hProcess)))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    fn system(program: &str) -> PathBuf {
        Path::new(&std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(program)
    }

    #[test]
    fn whoever_reads_from_this_process_does_not_wait_for_it() {
        let (mut from, to) = io::pipe().unwrap();
        // As a shell leaves it: a pipe to hand on that is none of the three.
        // SAFETY: the pipe is open.
        worked(unsafe {
            SetHandleInformation(to.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
        })
        .unwrap();
        let args = ["-n", "6", "127.0.0.1"].map(OsStr::new);
        let child = start_apart(&system("ping.exe"), &args, &std::env::temp_dir(), None).unwrap();
        drop(to);
        from.read_to_end(&mut Vec::new()).unwrap();
        // One that ends lets go of the pipe a moment before it has ended.
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(child.try_wait().unwrap(), None, "it waited for the end");
        assert_eq!(child.wait().unwrap(), 0);
    }

    #[test]
    fn its_errors_go_to_the_file() {
        let folder = std::env::temp_dir().join(format!("hidecore-apart-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let log = folder.join("its errors.log");
        let args = [OsStr::new("no such program")];
        let errors = Some(File::create(&log).unwrap());
        let child = start_apart(&system("where.exe"), &args, &folder, errors).unwrap();
        assert_eq!(child.wait().unwrap(), 1);
        assert!(std::fs::metadata(&log).unwrap().len() > 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
