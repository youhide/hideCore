//! The Mac's clipboard, as far as Linux programs have to do with it: for text.
//!
//! Looking whether there is something new reads nothing of it. The text is read only when a program
//! pastes, and nothing of it is written to a log.

use std::cell::Cell;

use objc2_app_kit::{NSBeep, NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::{NSArray, NSString};

/// Its `Debug` says how long it is, not what.
#[derive(Clone, PartialEq, Eq)]
pub struct Text(pub String);

impl std::fmt::Debug for Text {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "Text({} bytes)", self.0.len())
    }
}

#[derive(Default)]
pub(super) struct Clipboard {
    /// The Mac counts whenever something else is in it. This was the last that Linux knows of.
    known: Cell<Option<isize>>,
}

impl Clipboard {
    /// Whether there is a text, if Linux does not know yet what is there.
    pub(super) fn news(&self) -> Option<bool> {
        let board = NSPasteboard::generalPasteboard();
        let count = board.changeCount();
        if self.known.replace(Some(count)) == Some(count) {
            return None;
        }
        // SAFETY: AppKit's own name for it.
        let kinds = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]);
        Some(board.availableTypeFromArray(&kinds).is_some())
    }

    /// `None`: there is no text, or macOS or the user does not want it to be read.
    pub(super) fn text(&self) -> Option<String> {
        let board = NSPasteboard::generalPasteboard();
        // SAFETY: as above.
        let text = board.stringForType(unsafe { NSPasteboardTypeString })?;
        Some(text.to_string())
    }

    /// Linux knows what it is.
    pub(super) fn takes(&self, text: &Text) {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: as above.
        board.setString_forType(&NSString::from_str(&text.0), unsafe {
            NSPasteboardTypeString
        });
        self.known.set(Some(board.changeCount()));
    }
}

/// Something did not work that the user asked for with a key.
pub(super) fn beep() {
    NSBeep();
}
