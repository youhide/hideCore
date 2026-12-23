//! The console that this process is at, for a program that runs somewhere else: every key
//! goes there as a terminal has it, and what comes back is shown as one shows it.
//!
//! The console belongs to the shell too, which goes on after this process. So what is
//! changed is put back when this ends, also by Ctrl+Break or when the window is closed.

use std::io::{self, Write};
use std::ptr::null_mut;
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Globalization::CP_UTF8;
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO, CTRL_BREAK_EVENT, CTRL_C_EVENT,
    DISABLE_NEWLINE_AUTO_RETURN, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
    ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    ENABLE_WINDOW_INPUT, GetConsoleMode, GetConsoleOutputCP, GetConsoleScreenBufferInfo,
    GetStdHandle, INPUT_RECORD, KEY_EVENT, KEY_EVENT_RECORD, LEFT_CTRL_PRESSED, RIGHT_CTRL_PRESSED,
    ReadConsoleInputW, STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    SetConsoleCtrlHandler, SetConsoleMode, SetConsoleOutputCP, WINDOW_BUFFER_SIZE_EVENT,
};
use windows_sys::core::BOOL;

use super::handle::worked;

const VK_MENU: u16 = 0x12;
const VK_SPACE: u16 = 0x20;
const VK_2: u16 = 0x32;

fn handle(which: STD_HANDLE) -> HANDLE {
    // SAFETY: it only looks up what this process has.
    unsafe { GetStdHandle(which) }
}

/// `None` if it does not lead to a console.
fn mode(which: STD_HANDLE) -> Option<CONSOLE_MODE> {
    let mut mode = 0;
    // SAFETY: the system refuses a handle that is none, or not a console's.
    (unsafe { GetConsoleMode(handle(which), &mut mode) } != 0).then_some(mode)
}

fn set_mode(which: STD_HANDLE, mode: CONSOLE_MODE) -> io::Result<()> {
    // SAFETY: as above.
    worked(unsafe { SetConsoleMode(handle(which), mode) })
}

/// Whether both the input and the output of this process are a console.
pub fn is_at_one() -> bool {
    mode(STD_INPUT_HANDLE).is_some() && mode(STD_OUTPUT_HANDLE).is_some()
}

/// The columns and rows of the console's window.
pub fn size() -> Option<(u16, u16)> {
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: the system refuses a handle that is no console's, and fills in the rest.
    let there = unsafe { GetConsoleScreenBufferInfo(handle(STD_OUTPUT_HANDLE), &mut info) } != 0;
    let window = info.srWindow;
    let long = |from: i16, to: i16| u16::try_from(i32::from(to) - i32::from(from) + 1).ok();
    let size = there.then(|| {
        Some((
            long(window.Left, window.Right)?,
            long(window.Top, window.Bottom)?,
        ))
    });
    size.flatten()
        .filter(|(columns, rows)| *columns > 0 && *rows > 0)
}

/// What of the console is changed here: the modes, and the code page.
#[cfg(test)]
pub(super) fn settings() -> ([Option<CONSOLE_MODE>; 3], u32) {
    let modes = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(mode);
    // SAFETY: it asks for a number.
    (modes, unsafe { GetConsoleOutputCP() })
}

/// Calls what the system calls for Ctrl+Break.
#[cfg(test)]
pub(super) fn end() {
    // SAFETY: any thread may call it.
    unsafe { ending(1) };
}

/// How the console was before.
struct Before {
    modes: Vec<(STD_HANDLE, CONSOLE_MODE)>,
    code_page: u32,
}

static BEFORE: Mutex<Option<Before>> = Mutex::new(None);

fn put_back() {
    let before = BEFORE.lock().unwrap_or_else(PoisonError::into_inner).take();
    let Some(before) = before else { return };
    for (which, mode) in before.modes {
        let _ = set_mode(which, mode);
    }
    // SAFETY: a number is all that it takes.
    unsafe { SetConsoleOutputCP(before.code_page) };
}

/// What the system calls, on a thread of its own, before it ends this process for Ctrl+C,
/// Ctrl+Break or a window that closes.
unsafe extern "system" fn ending(_: u32) -> BOOL {
    put_back();
    // It ends as it would have.
    0
}

/// Has Ctrl+C and Ctrl+Break end the other programs in the console, those that this one starts
/// among them, and not this one.
///
/// A program may also ignore Ctrl+C by a mark that all that it starts gets, as Git's shell
/// gives it to what runs in the background. If this process has that from somebody, it goes.
pub fn interrupt_others() -> io::Result<()> {
    unsafe extern "system" fn ignoring(what: u32) -> BOOL {
        matches!(what, CTRL_C_EVENT | CTRL_BREAK_EVENT).into()
    }
    // SAFETY: the function is there for as long as the process.
    unsafe {
        worked(SetConsoleCtrlHandler(None, 0))?;
        worked(SetConsoleCtrlHandler(Some(ignoring), 1))
    }
}

/// The console shows what a program on Linux says, until this is dropped.
pub struct Taken(());

impl Taken {
    /// With `keys` every key goes to who reads [`Keys`], Ctrl+C among them.
    pub fn begin(keys: bool) -> io::Result<Self> {
        let modes = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
        let modes = modes.map(|which| Some((which, mode(which)?)));
        let before = Before {
            modes: modes.into_iter().flatten().collect(),
            // SAFETY: it asks for a number.
            code_page: unsafe { GetConsoleOutputCP() },
        };
        let modes = before.modes.clone();
        *BEFORE.lock().unwrap_or_else(PoisonError::into_inner) = Some(before);
        // From here on dropping it puts everything back.
        let taken = Self(());
        // SAFETY: the function is there for as long as the process.
        worked(unsafe { SetConsoleCtrlHandler(Some(ending), 1) })?;
        for (which, mode) in modes {
            if which != STD_INPUT_HANDLE {
                let shows = mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
                // A program with a terminal ends its lines with both characters itself.
                let ends = if keys { DISABLE_NEWLINE_AUTO_RETURN } else { 0 };
                set_mode(which, shows | ends)?;
            } else if keys {
                let not = ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT;
                let raw = mode & !not | ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT;
                set_mode(which, raw)?;
            }
        }
        // SAFETY: a number is all that it takes. Without a console it does nothing.
        unsafe { SetConsoleOutputCP(CP_UTF8) };
        Ok(taken)
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        put_back();
        // SAFETY: it is the one that was added.
        unsafe { SetConsoleCtrlHandler(Some(ending), 0) };
    }
}

/// What somebody did at the console.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// What they typed or pasted, as a terminal sends it, in UTF-8.
    pub typed: Vec<u8>,
    /// Whether the window has another size.
    pub resized: bool,
}

/// The keys of a console that is [`Taken`].
#[derive(Default)]
pub struct Keys {
    /// The first half of a character, whose other half is still to come.
    half: Option<u16>,
}

impl Keys {
    /// Waits until something is done.
    pub fn wait(&mut self) -> io::Result<Done> {
        let mut records = [INPUT_RECORD::default(); 256];
        loop {
            let mut read = 0;
            // SAFETY: the array has as many as are said, and the system says how many it filled.
            worked(unsafe {
                ReadConsoleInputW(
                    handle(STD_INPUT_HANDLE),
                    records.as_mut_ptr(),
                    records.len() as u32,
                    &mut read,
                )
            })?;
            let done = self.take(&records[..read as usize]);
            if done != Done::default() {
                return Ok(done);
            }
        }
    }

    fn take(&mut self, records: &[INPUT_RECORD]) -> Done {
        let mut units: Vec<u16> = self.half.take().into_iter().collect();
        let mut resized = false;
        for record in records {
            match u32::from(record.EventType) {
                WINDOW_BUFFER_SIZE_EVENT => resized = true,
                KEY_EVENT => {
                    // SAFETY: the type says which of them it is.
                    let key = unsafe { record.Event.KeyEvent };
                    if let Some(unit) = typed(&key) {
                        let times = key.wRepeatCount.max(1);
                        units.extend(std::iter::repeat_n(unit, times.into()));
                    }
                }
                _ => {}
            }
        }
        self.half = units.pop_if(|unit| (0xd800..0xdc00).contains(unit));
        Done {
            typed: String::from_utf16_lossy(&units).into_bytes(),
            resized,
        }
    }
}

/// What a key types, if it does. The console has made a terminal's sequences of those that
/// have no character, one event for each part.
fn typed(key: &KEY_EVENT_RECORD) -> Option<u16> {
    // SAFETY: both are the same two bytes.
    let unit = unsafe { key.uChar.UnicodeChar };
    let down = key.bKeyDown != 0;
    if unit != 0 {
        // A character by its number is there once Alt is let go.
        return (down || key.wVirtualKeyCode == VK_MENU).then_some(unit);
    }
    let control = key.dwControlKeyState & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0;
    // Ctrl+Space and Ctrl+@ are the character zero. Others with it type nothing.
    (down && control && [VK_SPACE, VK_2].contains(&key.wVirtualKeyCode)).then_some(0)
}

/// Where this process says things: to a console as it is, for a [`Taken`] one to make sense
/// of. What the library has for that refuses what is not text.
pub enum Said {
    Output,
    Errors,
}

impl Write for Said {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let which = match self {
            Self::Output => STD_OUTPUT_HANDLE,
            Self::Errors => STD_ERROR_HANDLE,
        };
        if mode(which).is_none() {
            return match self {
                Self::Output => io::stdout().write(bytes),
                Self::Errors => io::stderr().write(bytes),
            };
        }
        let bytes = &bytes[..bytes.len().min(16 << 10)];
        let mut written = 0;
        // SAFETY: the bytes are there until the call is over, which waits for nobody else.
        worked(unsafe {
            WriteFile(
                handle(which),
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                null_mut(),
            )
        })?;
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Output => io::stdout().flush(),
            Self::Errors => io::stderr().flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Console::{INPUT_RECORD_0, KEY_EVENT_RECORD_0};

    use super::*;

    fn key(unit: u16, code: u16, down: bool, control: bool) -> INPUT_RECORD {
        INPUT_RECORD {
            EventType: KEY_EVENT as u16,
            Event: INPUT_RECORD_0 {
                KeyEvent: KEY_EVENT_RECORD {
                    bKeyDown: down.into(),
                    wRepeatCount: 1,
                    wVirtualKeyCode: code,
                    wVirtualScanCode: 0,
                    uChar: KEY_EVENT_RECORD_0 { UnicodeChar: unit },
                    dwControlKeyState: if control { LEFT_CTRL_PRESSED } else { 0 },
                },
            },
        }
    }

    #[test]
    fn what_keys_type() {
        let mut keys = Keys::default();
        let text: Vec<_> = "aç\u{1b}[A\r\u{3}\u{1a}"
            .encode_utf16()
            .flat_map(|unit| [key(unit, 0x41, true, false), key(unit, 0x41, false, false)])
            .collect();
        let done = keys.take(&text);
        assert_eq!(done.typed, "aç\u{1b}[A\r\u{3}\u{1a}".as_bytes());
        // Ctrl alone, Ctrl+Space, and what Alt and a number make.
        let others = [
            key(0, 0x11, true, true),
            key(0, VK_SPACE, true, true),
            key(0, VK_SPACE, false, true),
            key(0xe9, VK_MENU, false, false),
        ];
        assert_eq!(keys.take(&others).typed, "\0é".as_bytes());
        // One character in two parts, which come apart.
        let face: Vec<u16> = "😀".encode_utf16().collect();
        let first = keys.take(&[key(face[0], 0, true, false)]);
        assert_eq!(first, Done::default());
        let second = keys.take(&[key(face[1], 0, true, false)]);
        assert_eq!(second.typed, "😀".as_bytes());
        let window = INPUT_RECORD {
            EventType: WINDOW_BUFFER_SIZE_EVENT as u16,
            Event: INPUT_RECORD_0::default(),
        };
        let resized = keys.take(&[window]);
        assert!(resized.resized && resized.typed.is_empty());
    }
}
