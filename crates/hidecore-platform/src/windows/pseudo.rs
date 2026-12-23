//! A console of our own making, for a program that is to have a terminal which is somewhere
//! else.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, PSEUDOCONSOLE_INHERIT_CURSOR,
    ResizePseudoConsole,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::handle::{wide, worked};
use super::job::Job;

/// The console. What runs in it is told to end when it is dropped, and what it still says
/// has to be read meanwhile.
pub struct Console(HPCON);

// SAFETY: it is a number to the system, whose calls may come from any thread.
unsafe impl Send for Console {}
// SAFETY: as above.
unsafe impl Sync for Console {}

fn coord((columns, rows): (u16, u16)) -> COORD {
    let fits = |many: u16| i16::try_from(many).unwrap_or(i16::MAX).max(1);
    COORD {
        X: fits(columns),
        Y: fits(rows),
    }
}

impl Console {
    pub fn resize(&self, size: (u16, u16)) -> io::Result<()> {
        // SAFETY: the console is there as long as `self`.
        result(unsafe { ResizePseudoConsole(self.0, coord(size)) })
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: it is closed once.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

fn result(result: i32) -> io::Result<()> {
    if result < 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(())
}

/// A program that runs in a console of ours.
pub struct Started {
    pub console: Console,
    /// What is typed at it.
    pub input: File,
    /// What is to be shown.
    pub output: File,
    pub child: Child,
    /// It and all that it starts.
    pub job: Job,
}

pub struct Child(OwnedHandle);

impl Child {
    /// Waits for its end, and returns its exit code.
    pub fn wait(&self) -> io::Result<u32> {
        let mut code = 0;
        // SAFETY: the handle is open as long as `self`.
        unsafe {
            if WaitForSingleObject(self.0.as_raw_handle(), INFINITE) != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error());
            }
            worked(GetExitCodeProcess(self.0.as_raw_handle(), &mut code))?;
        }
        Ok(code)
    }
}

/// What a terminal answers that is asked where its cursor is, and has it at the top.
pub const AT_THE_TOP: &[u8] = b"\x1b[1;1R";

/// Starts `program` in a new console, with this process's environment and `more`.
///
/// With `goes_on` the console begins below what the terminal shows already, and does not clear
/// it. It asks for the cursor first, and does nothing until somebody answered.
pub fn start(
    program: &Path,
    args: &[&OsStr],
    more: Vec<(OsString, OsString)>,
    folder: &Path,
    size: (u16, u16),
    goes_on: bool,
) -> io::Result<Started> {
    let flags = if goes_on {
        PSEUDOCONSOLE_INHERIT_CURSOR
    } else {
        0
    };
    let ((from_us, input), (output, to_us)) = (io::pipe()?, io::pipe()?);
    let mut console: HPCON = 0;
    // SAFETY: the pipes are open until the call is over, and the console has its own handles
    // of them then.
    result(unsafe {
        CreatePseudoConsole(
            coord(size),
            from_us.as_raw_handle(),
            to_us.as_raw_handle(),
            flags,
            &mut console,
        )
    })?;
    let console = Console(console);
    drop((from_us, to_us));
    let job = Job::new()?;

    let mut line = command_line(program, args);
    let environment = environment(more);
    let (program, folder) = (wide(program), wide(folder));
    let attributes = Attributes::new(&console)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // No handles, or it would have copies of ours where ours lead elsewhere, and not the
    // console.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = attributes.list();
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: the texts end with a zero, the environment with two, and all are there until the
    // call is over. Both handles are new, and ours alone.
    let (child, thread) = unsafe {
        worked(CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            environment.as_ptr().cast(),
            folder.as_ptr(),
            (&raw const startup).cast(),
            &mut process,
        ))?;
        (
            OwnedHandle::from_raw_handle(process.hProcess),
            OwnedHandle::from_raw_handle(process.hThread),
        )
    };
    // It runs only once it is in the job: what it started before would not be.
    // SAFETY: the handles are open.
    let begun = job.take(&child).and_then(|()| unsafe {
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
    if let Err(error) = begun {
        // SAFETY: as above. It never ran.
        unsafe { TerminateProcess(child.as_raw_handle(), 1) };
        return Err(error);
    }
    Ok(Started {
        console,
        input: OwnedHandle::from(input).into(),
        output: OwnedHandle::from(output).into(),
        child: Child(child),
        job,
    })
}

/// What says that a new process is to be in the console.
struct Attributes(Vec<usize>);

impl Attributes {
    fn new(console: &Console) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: without a list it only says how many bytes one takes, and the one that is made
        // has as many. The console goes in as the number that it is, and outlives the list.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
            let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
            worked(InitializeProcThreadAttributeList(
                list.as_mut_ptr().cast(),
                1,
                0,
                &mut size,
            ))?;
            let attributes = Self(list);
            worked(UpdateProcThreadAttribute(
                attributes.list(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as *const _,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            ))?;
            Ok(attributes)
        }
    }

    fn list(&self) -> *mut core::ffi::c_void {
        self.0.as_ptr().cast_mut().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: it was made, and nobody uses it any more.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// What a program finds its words in, `program` first.
pub(super) fn command_line(program: &Path, args: &[&OsStr]) -> Vec<u16> {
    let mut line = Vec::new();
    for word in std::iter::once(program.as_os_str()).chain(args.iter().copied()) {
        if !line.is_empty() {
            line.push(u16::from(b' '));
        }
        quote(word, &mut line);
    }
    line.push(0);
    line
}

/// A word of a command line, as programs take one apart: backslashes count only before a
/// quotation mark.
fn quote(word: &OsStr, line: &mut Vec<u16>) {
    const MARK: u16 = b'"' as u16;
    const BACK: u16 = b'\\' as u16;
    line.push(MARK);
    let mut backs = 0;
    for unit in word.encode_wide() {
        if unit == MARK {
            line.extend(std::iter::repeat_n(BACK, backs + 1));
        }
        backs = if unit == BACK { backs + 1 } else { 0 };
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(BACK, backs));
    line.push(MARK);
}

/// This process's variables with `more`, as one that is started takes them.
pub(super) fn environment(more: Vec<(OsString, OsString)>) -> Vec<u16> {
    // Windows wants them in order, and knows no capitals in a name.
    let mut all: BTreeMap<OsString, (OsString, OsString)> = BTreeMap::new();
    for (name, value) in std::env::vars_os().chain(more) {
        all.insert(name.to_ascii_uppercase(), (name, value));
    }
    let mut block = Vec::new();
    for (name, value) in all.values() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide().take_while(|unit| *unit != 0));
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use super::super::console::{self, Keys, Said, Taken};
    use super::*;

    const ROLE: &str = "HIDECORE_TEST_CONSOLE";

    /// Runs a test of this program again, in a console of its own.
    fn again(test: &str, role: &str) -> Started {
        let program = std::env::current_exe().unwrap();
        let args = ["--exact", test, "--nocapture"].map(OsStr::new);
        let more = vec![(ROLE.into(), role.into())];
        start(
            &program,
            &args,
            more,
            &std::env::temp_dir(),
            (91, 17),
            false,
        )
        .unwrap()
    }

    /// What is on the screen until `until` was said.
    fn read(mut from: &File, said: &mut String, until: &str) {
        let mut buffer = [0; 4096];
        let begin = Instant::now();
        while !said.contains(until) {
            assert!(begin.elapsed() < Duration::from_secs(20), "{said:?}");
            let read = from.read(&mut buffer).unwrap();
            assert!(read > 0, "it ended: {said:?}");
            said.push_str(&String::from_utf8_lossy(&buffer[..read]));
        }
    }

    /// The console's own settings, which are to be as before when this ends.
    fn settings() -> String {
        format!("{:?}", console::settings())
    }

    #[test]
    fn keys_go_as_they_are_and_the_console_is_put_back() {
        const TEST: &str =
            "windows::pseudo::tests::keys_go_as_they_are_and_the_console_is_put_back";
        if std::env::var(ROLE).as_deref() == Ok("take") {
            let before = settings();
            let taken = Taken::begin(true).unwrap();
            assert_ne!(settings(), before);
            // As the system does it before it ends the process.
            console::end();
            assert_eq!(settings(), before);
            drop(taken);
            let taken = Taken::begin(true).unwrap();
            // Half a character at a time.
            let mut out = Said::Output;
            for part in ["[size {:?}] ação ".replace("{:?}", &format!("{:?}", console::size()))] {
                for byte in part.as_bytes().chunks(1) {
                    out.write_all(byte).unwrap();
                }
            }
            out.write_all(b"\x1b[1mready\x1b[0m.").unwrap();
            let mut keys = Keys::default();
            let mut typed = Vec::new();
            loop {
                let done = keys.wait().unwrap();
                if done.resized {
                    write!(out, "[now {:?}]", console::size()).unwrap();
                }
                typed.extend(done.typed);
                if typed.ends_with(b"q") {
                    break;
                }
            }
            write!(
                out,
                "[typed {}]",
                String::from_utf8_lossy(&typed).escape_default()
            )
            .unwrap();
            drop(taken);
            assert_eq!(settings(), before);
            print!("[put back]");
            std::io::stdout().flush().unwrap();
            std::process::exit(7);
        }
        let mut started = again(TEST, "take");
        let mut said = String::new();
        read(&started.output, &mut said, "ready");
        assert!(said.contains("[size Some((91, 17))] ação "), "{said:?}");
        started.console.resize((100, 30)).unwrap();
        read(&started.output, &mut said, "[now Some((100, 30))]");
        started
            .input
            .write_all("a\x03\x1a\x1b[Aç😀\rq".as_bytes())
            .unwrap();
        read(&started.output, &mut said, "[put back]");
        let typed = r"[typed a\u{3}\u{1a}\u{1b}[A\u{e7}\u{1f600}\rq]";
        assert!(said.replace("\r\n", "").contains(typed), "{said:?}");
        assert_eq!(started.child.wait().unwrap(), 7);
        let Started {
            console, output, ..
        } = started;
        let rest = std::thread::spawn(move || std::io::copy(&mut { output }, &mut std::io::sink()));
        drop(console);
        rest.join().unwrap().unwrap();
    }

    #[test]
    fn words_come_out_as_they_went_in() {
        let quoted = |word: &str| {
            let mut line = Vec::new();
            quote(OsStr::new(word), &mut line);
            String::from_utf16(&line).unwrap()
        };
        assert_eq!(quoted("a b"), r#""a b""#);
        assert_eq!(quoted(""), r#""""#);
        assert_eq!(quoted(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quoted(r#"say "hi\""#), r#""say \"hi\\\"""#);
    }
}
