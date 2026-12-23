//! What the app asks of its windows that GPUI does not.

use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, msg_send};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The system's own window behind one of the app's. It never leaves the main
/// thread.
pub struct AppWindow(Retained<AnyObject>);

impl AppWindow {
    /// `None` away from the main thread, or once the window is closed.
    pub fn of(window: &impl HasWindowHandle) -> Option<Self> {
        MainThreadMarker::new()?;
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return None;
        };
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        // SAFETY: the view is alive as long as `window` is borrowed, and this
        // is the main thread.
        let window: Option<Retained<AnyObject>> = unsafe { msg_send![view, window] };
        window.map(Self)
    }

    /// Whether a question is on it. macOS does not quit the app until it is answered.
    pub fn is_asking(&self) -> bool {
        // SAFETY: an `NSWindow`, held here, on the main thread, which it cannot leave.
        let sheet: Option<Retained<AnyObject>> = unsafe { msg_send![&self.0, attachedSheet] };
        sheet.is_some()
    }

    /// Takes the window off the screen and its views out of the keyboard
    /// focus, before it is closed.
    ///
    /// On a Mac with a Touch Bar, AppKit watches the responder chain of the
    /// focused window and lets go of its views only at the next screen update.
    /// A window that is closed sooner frees them, and AppKit then throws an
    /// exception that ends the app.
    ///
    /// AppKit gives the focus to another of the app's windows meanwhile, and
    /// tells it: not from inside an update of GPUI, which would miss it.
    pub fn put_away(&self) {
        let nothing = std::ptr::null_mut::<AnyObject>();
        // SAFETY: an `NSWindow`, held here, on the main thread, which it
        // cannot leave. Without a view named, it has the keys itself.
        unsafe {
            let _: bool = msg_send![&self.0, makeFirstResponder: nothing];
            let _: () = msg_send![&self.0, orderOut: nothing];
        }
    }
}

/// Whether the user asked macOS for less motion, under Accessibility.
pub fn reduces_motion() -> bool {
    let Some(class) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    // SAFETY: a class method that returns the one shared object, and a property of it
    // that is a plain `BOOL`. Neither needs the main thread.
    unsafe {
        let shared: Retained<AnyObject> = msg_send![class, sharedWorkspace];
        msg_send![&shared, accessibilityDisplayShouldReduceMotion]
    }
}
