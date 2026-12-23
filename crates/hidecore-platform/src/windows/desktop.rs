//! What the desktop looks like, and when that changes.

use std::io;
use std::ptr::{null, null_mut};
use std::sync::LazyLock;

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, ERROR_SUCCESS, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GWLP_USERDATA, GetWindowLongPtrW,
    RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SPI_GETCLIENTAREAANIMATION,
    SetWindowLongPtrW, SystemParametersInfoW, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_SETTINGCHANGE,
    WNDCLASSW,
};

use super::handle::{wide, worked};

/// Whether the user asked Windows for less motion: its animations are off.
pub fn reduces_motion() -> bool {
    let mut moves = 1i32;
    // SAFETY: the answer is a number of this size, which is there until the call is over.
    let known =
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut moves).cast(), 0) };
    known != 0 && moves == 0
}

/// What an icon beside the clock has to go by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taskbar {
    /// Whether it is light, so that icons are dark.
    pub light: bool,
    /// How many pixels an icon there is wide and high.
    pub icon: u32,
}

impl Taskbar {
    pub fn now() -> Self {
        Self {
            light: is_light(),
            icon: icon_side(),
        }
    }
}

/// The taskbar has a color of its own, apart from that of the apps. Without the user's
/// choice it is dark.
fn is_light() -> bool {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("SystemUsesLightTheme");
    let mut light = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: both texts end in zero, and the number and its size are there until the call
    // is over, which writes no more than that size.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut light).cast(),
            &raw mut size,
        )
    };
    result == ERROR_SUCCESS && light != 0
}

/// At the scale of the display that the taskbar is on, which may have changed since the
/// user logged in.
fn icon_side() -> u32 {
    let class = wide("Shell_TrayWnd");
    // SAFETY: the text ends in zero and is there until the call is over. The others take
    // plain numbers; a window that is gone meanwhile has a scale of zero.
    let side = unsafe {
        let taskbar = FindWindowW(class.as_ptr(), null());
        let dpi = match GetDpiForWindow(taskbar) {
            0 => GetDpiForSystem(),
            dpi => dpi,
        };
        GetSystemMetricsForDpi(SM_CXSMICON, dpi)
    };
    u32::try_from(side)
        .ok()
        .filter(|side| *side > 0)
        .unwrap_or(16)
}

type Tell = Box<dyn Fn()>;

/// Hears of changes to the desktop's looks, its displays and its taskbar, until it is
/// dropped. Windows tells windows of them, so this is one that nobody sees; the thread that
/// made it has to take its messages.
pub struct Changes {
    window: HWND,
    tell: *mut Tell,
}

/// Said to all when Explorer has made a new taskbar.
static NEW_TASKBAR: LazyLock<u32> = LazyLock::new(|| {
    let name = wide("TaskbarCreated");
    // SAFETY: the text ends in zero and is there until the call is over.
    unsafe { RegisterWindowMessageW(name.as_ptr()) }
});

impl Changes {
    /// `tell` hears of each in the middle of anything, often of many at once, and must not
    /// drop this.
    pub fn tell(tell: impl Fn() + 'static) -> io::Result<Self> {
        let class = wide("hideCore changes");
        // SAFETY: without a name it is this program itself, which stays.
        let program = unsafe { GetModuleHandleW(null()) };
        let described = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(heard),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: program,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        // SAFETY: Windows copies the description and its name.
        if unsafe { RegisterClassW(&raw const described) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS as i32) {
                return Err(error);
            }
        }
        // One for messages alone would not hear what is said to all.
        // SAFETY: the class is there, and its name until the call is over.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                program,
                null(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        let tell = Box::into_raw(Box::new(Box::new(tell) as Tell));
        // SAFETY: the window is this one's own. What it points to stays until it is gone.
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, tell as isize) };
        Ok(Self { window, tell })
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        // SAFETY: a window's thread alone can end it, and this one has not left its thread:
        // it holds pointers, so it is not `Send`. Nobody hears of anything after that, so
        // nobody uses the closure, which came from a `Box`.
        unsafe {
            SetWindowLongPtrW(self.window, GWLP_USERDATA, 0);
            let _ = worked(DestroyWindow(self.window));
            drop(Box::from_raw(self.tell));
        }
    }
}

unsafe extern "system" fn heard(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    let changes = [WM_SETTINGCHANGE, WM_DISPLAYCHANGE, WM_DPICHANGED];
    if changes.contains(&message) || message == *NEW_TASKBAR {
        // SAFETY: it is null, or the closure of a `Changes` that is there still.
        let tell = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Tell).as_ref() };
        if let Some(tell) = tell {
            tell();
        }
    }
    // SAFETY: what Windows gave goes back to it as it came.
    unsafe { DefWindowProcW(window, message, first, second) }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NULL};

    use super::*;

    #[test]
    fn a_taskbar_has_icons_of_a_size() {
        assert!((16..=80).contains(&Taskbar::now().icon));
    }

    #[test]
    fn it_tells_of_changes_until_it_is_dropped() {
        let count = Rc::new(Cell::new(0));
        let make = || {
            let count = count.clone();
            Changes::tell(move || count.set(count.get() + 1)).unwrap()
        };
        let (first, second) = (make(), make());
        // SAFETY: plain messages, to windows of this thread.
        let say = |to: &Changes, what| unsafe { SendMessageW(to.window, what, 0, 0) };
        say(&first, WM_SETTINGCHANGE);
        say(&second, *NEW_TASKBAR);
        assert_eq!(count.get(), 2);
        say(&first, WM_NULL);
        assert_eq!(count.get(), 2);
        drop(first);
        say(&second, WM_DISPLAYCHANGE);
        assert_eq!(count.get(), 3);
        drop(second);
        assert_eq!(Rc::strong_count(&count), 1);
    }
}
