//! A window for a program that wants a terminal.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null;

use windows_sys::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION,
    STARTUPINFOW,
};

use super::handle::{wide, worked};
use super::pseudo::{command_line, environment};

/// Starts `program` in a window of its own, which the terminal opens that the user set as the
/// default one, with this process's environment and `more`.
///
/// No `cmd` has a part in it, which would read its signs in a path. And Rust's own way would
/// give the program this process's input and output, where that has any.
pub fn open(
    title: &str,
    program: &Path,
    args: &[&OsStr],
    more: Vec<(OsString, OsString)>,
) -> io::Result<()> {
    let mut line = command_line(program, args);
    let environment = environment(more);
    let program = wide(program);
    let mut title = wide(title);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpTitle: title.as_mut_ptr(),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: the texts end with a zero, the environment with two, and all are there until the
    // call is over. Both handles are new, ours alone, and closed at once: nobody waits.
    unsafe {
        worked(CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            null(),
            &startup,
            &mut process,
        ))?;
        drop(OwnedHandle::from_raw_handle(process.hProcess));
        drop(OwnedHandle::from_raw_handle(process.hThread));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::IsTerminal;
    use std::time::{Duration, Instant};

    use super::*;

    const SAYS: &str = "HIDECORE_TEST_SAYS";

    /// A window opens for a moment.
    #[test]
    fn it_is_a_terminal_of_its_own() {
        let folder = std::env::temp_dir().join(format!("hidecore-window-{}", std::process::id()));
        // What a user's name may have, and `cmd` has a meaning for.
        let bin = folder.join("a b&c^d (e) %OS%");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("program.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        let says = folder.join("says");
        let args = ["--ignored", "--nocapture", "in_the_window"].map(OsStr::new);
        let more = vec![(SAYS.into(), says.clone().into())];
        open("hideCore", &program, &args, more).unwrap();
        let begun = Instant::now();
        let wait_for = |done: &dyn Fn() -> bool| {
            while !done() {
                assert!(begun.elapsed() < Duration::from_secs(10), "too long");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for(&|| std::fs::read(&says).is_ok_and(|said| !said.is_empty()));
        assert_eq!(std::fs::read_to_string(&says).unwrap(), "true true");
        // Windows keeps a program as long as it runs.
        wait_for(&|| std::fs::remove_dir_all(&folder).is_ok());
    }

    #[test]
    #[ignore = "the other test runs it"]
    fn in_the_window() {
        let Some(says) = std::env::var_os(SAYS) else {
            return;
        };
        let (input, output) = (io::stdin(), io::stdout());
        let said = format!("{} {}", input.is_terminal(), output.is_terminal());
        std::fs::write(says, said).unwrap();
    }
}
