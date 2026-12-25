use serde::{Deserialize, Serialize};

use crate::keyboard::Keyboard;

/// What the compositor says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromGuest {
    /// The answer to the other side's.
    Hello { version: u32 },
    /// This window is there, or something of it is different now: always all of it. A new one is
    /// not to be shown before its first picture is complete.
    Window(Window),
    /// The window is no more. Its number does not come again.
    Gone { window: u32 },
    /// The next picture of a window begins. With the size of the one before, it starts as that one;
    /// else, and as the first on a stream, it is empty, and all of it comes.
    Picture {
        window: u32,
        /// Counts up from 1, for each window.
        number: u64,
        /// In pixels.
        width: u32,
        height: u32,
        /// Pixels for each point: the program's choice, which may not be the screen's. The window is
        /// as many points large as this gives.
        scale: u32,
        /// No pixel is see-through.
        opaque: bool,
        /// The last [`FromScreen::Configure`] that the program knew as it drew this. 0: none.
        answers: u64,
        /// Where a [menu](Window::is_menu) is with this picture. No other window says so.
        place: Option<Place>,
    },
    /// Pieces of the picture that has begun. The bytes of all of them follow the head, in this order.
    Parts { window: u32, parts: Vec<Part> },
    /// The picture that has begun is whole, and to be shown.
    Complete { window: u32, number: u64 },
    /// How the pointer looks over this window from now on.
    Cursor { window: u32, cursor: Cursor },
    /// The program asks for something that is the computer's to do.
    Wish { window: u32, wish: Wish },
    /// The next bytes of a text that a program copied. They follow the head.
    Copied {
        /// Counts up. Of a text that never ends, because another one came, nothing is to be kept.
        number: u64,
        /// All of it is here.
        last: bool,
    },
    /// A program copied a text that is too long, or that it did not give. The computer's clipboard
    /// stays as it is, and the user is to know it.
    NotCopied,
    /// A program pastes what [`FromScreen::Clipboard`] said is there. The answer is
    /// [`FromScreen::Pasted`] with this number.
    Paste { number: u64 },
}

/// What the screen's side says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromScreen {
    /// First of all.
    Hello {
        version: u32,
        /// Never empty. New windows are made for the first one.
        screens: Vec<Screen>,
        keyboard: Keyboard,
    },
    /// The screens are others now.
    Screens { screens: Vec<Screen> },
    /// The user chose another layout, or other speeds.
    Keyboard { keyboard: Keyboard },
    /// How a window is to be. The program draws anew for it, or does not; it may take another size
    /// than this, as a terminal does that has only whole letters.
    Configure {
        window: u32,
        /// Counts up from 1, for each window. A picture says which one it answers.
        number: u64,
        /// `None`: the program chooses.
        size: Option<Size>,
        /// Pixels for each point of the screen that it is on.
        scale: u32,
        /// It is the one that the user works in.
        active: bool,
        maximized: bool,
        fullscreen: bool,
        /// The user pulls at its edge right now.
        resizing: bool,
    },
    /// This picture is on the screen, and those before it are done with.
    Taken { window: u32, number: u64 },
    /// The keys go to this window from now on. With `None` to none: keys that are down count as let
    /// go.
    Focus { window: Option<u32>, held: Held },
    /// A key went down or up, for the window with the focus. Holding one down says nothing more: the
    /// program repeats it by itself.
    Key {
        /// As Linux numbers keys (`KEY_A` is 30), by their place and not by what they write.
        code: u32,
        down: bool,
        /// Milliseconds, from any beginning.
        time: u32,
    },
    /// The mouse.
    Pointer {
        window: u32,
        pointer: Pointer,
        time: u32,
    },
    /// The user closes the window. The program may ask back, or not do it. A menu is gone with this,
    /// and those that were opened from it.
    Close { window: u32 },
    /// Where the screen that this window is on has room for its menus. Never of a menu itself.
    Room { window: u32, room: Room },
    /// Something else is in the computer's clipboard than before, and no program put it there. Only
    /// whether it is a text is said: the text itself waits for a [`FromGuest::Paste`].
    Clipboard { has_text: bool },
    /// The next bytes of the text that a program pastes. They follow the head. Without any, and the
    /// last ones: it gets nothing.
    Pasted { number: u64, last: bool },
}

/// A window of a program's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub window: u32,
    /// The machine that its program runs in. `None`: a container.
    pub machine: Option<String>,
    /// What the program calls itself, such as `org.gnome.TextEditor`.
    pub program: String,
    pub title: String,
    /// It belongs to this other one, as a dialog does, and stays before it.
    pub parent: Option<u32>,
    /// It is open for a short while, as a menu is, a list to choose from, or a hint, and lies on its
    /// `parent`, which it always has. That may be a menu too. It has no title and no bar, and no
    /// focus of its own: keys are said to go to the window that all of it was opened from, and the
    /// compositor knows which menu they are for.
    pub is_menu: bool,
    /// The program draws its own title bar, with buttons. Else the computer has to.
    pub has_own_bar: bool,
    /// The program does not want to be smaller or larger than this.
    pub least: Option<Size>,
    pub most: Option<Size>,
}

/// In points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

/// Where a menu's top left is, in points from that of its parent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub x: i32,
    pub y: i32,
}

/// What a menu may cover of a screen, in points from the window's top left: so its own is mostly less
/// than nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A rectangle of a picture. Its bytes are its pixels row after row, each four bytes: blue, green, red
/// and how much it covers, by which the others are multiplied already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// In pixels, from the picture's top left.
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// How many bytes of the message are this part's.
    pub bytes: u32,
    /// They are one block of LZ4, without a frame or a length. Else they are the pixels, or a single
    /// one, if all of them are the same: most of a window is one color.
    pub packed: bool,
}

/// The names are those of CSS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Cursor {
    Named {
        name: String,
    },
    /// One of the program's own. Its pixels follow the head, as those of a [`Part`] do.
    Picture {
        width: u32,
        height: u32,
        scale: u32,
        /// The pixel that points.
        x: u32,
        y: u32,
        packed: bool,
    },
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Wish {
    /// The user pulls at the program's own title bar: the window follows the mouse from now on until the
    /// button is let go. The compositor hears nothing more of that button.
    Move,
    /// The same with an edge of the window.
    Resize {
        edge: Edge,
    },
    Minimize,
    Maximize {
        on: bool,
    },
    Fullscreen {
        on: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    /// What a window can have of it: without the menu bar and the Dock.
    pub size: Size,
    /// Pixels for each point: 2 on a Retina display.
    pub scale: u32,
    /// Pictures a second.
    pub rate: u32,
}

/// What is down as a window gets the focus.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// Their codes, as [`FromScreen::Key`] has them.
    pub keys: Vec<u32>,
    pub locks: Locks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locks {
    pub caps: bool,
    pub num: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Pointer {
    /// It is here, in points from the window's top left. The first one is how it comes in. While a
    /// button is down it may be outside.
    At {
        x: f64,
        y: f64,
    },
    /// It left the window.
    Left,
    Button {
        button: Button,
        down: bool,
    },
    /// In points, right and down. `fine`: from a trackpad, else from a wheel.
    Scroll {
        x: f64,
        y: f64,
        fine: bool,
    },
    /// The fingers are off the trackpad: what rolls on from here is the program's.
    ScrollEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}
