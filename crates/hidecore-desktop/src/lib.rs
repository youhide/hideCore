//! Windows of Linux programs on a Mac: what the compositor in the VM and the program that shows
//! its windows say to each other (ADR 0040, 5).
//!
//! It is one stream, both ways. Each message is a [head](wire) in JSON, and for pictures the bytes
//! that belong to it. The screen's side, that is the Mac, opens it and speaks first, with
//! [`FromScreen::Hello`]; the compositor answers with [`FromGuest::Hello`]. Both sides come from one
//! release, so other versions than one's own are not spoken: whoever sees one says its own, and ends
//! the stream.
//!
//! After that the compositor tells of every window that is there, each with its whole picture. So a
//! stream that broke is made anew, and nothing is lost: windows belong to the compositor, and this
//! only shows them. There is one screen's side at a time. Another one that comes takes its place.
//!
//! **Sizes.** Pictures are measured in pixels. All else is in points, as a program and macOS both
//! count: a window of 800×600 points has a picture of 1600×1200 on a Retina display. A picture's
//! first pixel is at the top left, and is where the window begins: the shadow that some programs draw
//! around themselves is cut off.
//!
//! **Pictures.** One is a [`FromGuest::Picture`], the [`FromGuest::Parts`] that differ from the one
//! before, and [`FromGuest::Complete`]. Between them come messages of other windows: a letter
//! does not wait for a neighbor's page. Only a complete one is shown, and then
//! [`FromScreen::Taken`] says so. The compositor has at most [`ON_THE_WAY`] pictures of a window
//! that were not taken; what the program draws meanwhile goes into the next one. It is also how
//! programs learn when to draw again: one whose window nobody sees gets no `Taken`, and rests.
//!
//! **Menus** are windows with a parent and a place. The compositor chooses the place, as the program
//! wants it and so that the menu is within the [`FromScreen::Room`] of the window. It closes them when
//! the user clicks into another program's window or the focus goes. What it does not see, such as a click
//! on a title bar, the screen's side says with [`FromScreen::Close`].
//!
//! **The clipboard** is for text. What a program copies goes to the computer's at once. What is in the
//! computer's stays there until a program with the focus asks for it. Neither side writes any of it to a log.
//!
//! **Races.** Both sides speak at any time. What names a window that is gone, or that is not known
//! yet, is passed over.
//!
//! **Trust.** The programs are the user's, and may be anyone's. The screen's side believes nothing:
//! [`wire::Decoder`] and [`picture::Canvas`] refuse what is larger than said here, and an error of
//! theirs ends the stream.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod handover;
mod keyboard;
mod message;
pub mod picture;
pub mod wire;

pub use keyboard::{Key, Keyboard, Sign};
pub use message::{
    Button, Cursor, Edge, FromGuest, FromScreen, Held, Locks, Part, Place, Pointer, Room, Screen,
    Size, Window, Wish,
};

/// Of all that is said here. Raised with every change, for no two versions speak to each other.
pub const VERSION: u32 = 2;

/// Pictures of one window that may be on their way: complete, and not taken yet.
pub const ON_THE_WAY: usize = 2;

/// Windows that may be there at once. A program that wants more gets none.
pub const WINDOWS: usize = 512;

/// The most pixels of a picture on one side.
pub const SIDE: u32 = 16_384;

/// The most pixels of a picture: more than an 8K screen has.
pub const PIXELS: u32 = 40 << 20;

/// The longest text of a program's, in bytes: a title, a name. The compositor cuts longer ones,
/// and takes control characters out.
pub const TEXT: usize = 1024;

/// The longest text that is copied from one side to the other, in bytes. Of a longer one nothing is.
pub const CLIPBOARD: usize = 16 << 20;

/// How far a menu may be from its parent, in points.
pub const FAR: i32 = 1 << 16;
