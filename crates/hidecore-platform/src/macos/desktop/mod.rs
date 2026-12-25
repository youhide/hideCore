//! Windows of Linux programs, each a native one (ADR 0040, 5).
//!
//! [`run`] takes the main thread, as AppKit wants it. A [`Desk`] tells it from any other thread what
//! the compositor in the VM said, and what the user does comes back as the messages that the
//! compositor knows. Pictures are drawn into a [`Surface`] elsewhere, and only shown here.

mod clipboard;
mod cursor;
mod keyboard;
mod surface;
mod window;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use hidecore_desktop::wire::BYTES;
use hidecore_desktop::{
    CLIPBOARD, FromScreen, Held, Keyboard, Locks, Place, Screen, Size, Window, Wish,
};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSEvent, NSEventMask, NSEventModifierFlags, NSMenu,
    NSMenuDidBeginTrackingNotification, NSMenuItem, NSScreen,
    NSTextInputContextKeyboardSelectionDidChangeNotification,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSString,
};

pub use clipboard::Text;
use clipboard::{Clipboard, beep};
pub use cursor::Cursor;
pub use surface::{Shown, Surface};
use window::View;

use super::vm::Result;

/// What to do with the windows.
#[derive(Clone, Debug)]
pub enum Order {
    /// It is there from its first picture on, or is different now.
    Window(Window),
    /// Its picture is this from now on.
    Show(Picture),
    Gone(u32),
    Cursor(u32, Cursor),
    Wish(u32, Wish),
    /// A program copied this.
    Copied(Text),
    /// A program copied something that the Mac does not get.
    NotCopied,
    /// A program pastes. The answer has this number.
    Paste(u64),
}

/// A whole one.
#[derive(Clone, Debug)]
pub struct Picture {
    pub window: u32,
    pub number: u64,
    pub pixels: Shown,
    /// In pixels.
    pub width: u32,
    pub height: u32,
    /// Pixels for each point, at least one.
    pub scale: u32,
    pub opaque: bool,
    /// The [`FromScreen::Configure`] that it answers.
    pub answers: u64,
    /// Only a menu has one, and always.
    pub place: Option<Place>,
}

/// The windows of this process, for its other threads.
#[derive(Clone, Copy, Debug)]
pub struct Desk;

impl Desk {
    /// In the order in which they are told. Before [`run`] shows anything they wait.
    pub fn tell(self, order: Order) {
        DispatchQueue::main().exec_async(move || {
            let shared = SHARED.with_borrow(Clone::clone);
            if let Some(shared) = shared {
                shared.follow(order);
            }
        });
    }
}

thread_local! {
    /// The one of this process. Only the main thread has it.
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

type Says = dyn Fn(FromScreen, &[u8]);

/// What all windows have in common.
struct Shared {
    on: Box<Says>,
    main: MainThreadMarker,
    windows: RefCell<HashMap<u32, Retained<View>>>,
    focus: Cell<Option<u32>>,
    /// The keys that the window with the focus was told are down.
    held: RefCell<BTreeSet<u32>>,
    keyboard: RefCell<Keyboard>,
    clipboard: Clipboard,
}

impl Shared {
    fn say(&self, message: FromScreen) {
        (self.on)(message, &[]);
    }

    /// To be called before anything that a program may take for "paste".
    fn looks_at_clipboard(&self) {
        if let Some(has_text) = self.clipboard.news() {
            self.say(FromScreen::Clipboard { has_text });
        }
    }

    /// Only a program that the user is at gets anything.
    fn pastes(&self, number: u64) {
        let text = self.focus.get().and_then(|_| self.clipboard.text());
        let mut text = text.unwrap_or_default();
        if text.len() > CLIPBOARD {
            text.clear();
            beep();
        }
        let mut left = text.as_bytes();
        loop {
            let (piece, rest) = left.split_at(left.len().min(BYTES));
            let last = rest.is_empty();
            (self.on)(FromScreen::Pasted { number, last }, piece);
            if last {
                return;
            }
            left = rest;
        }
    }

    /// The user turned to something that no program hears of. All that is open for a short while goes.
    fn closes_menus(&self) {
        let windows = self.windows.borrow();
        let is_menu = |view: &View| view.is_menu();
        for (window, view) in windows.iter().filter(|(_, view)| is_menu(view)) {
            // Those that were opened from others go with them.
            let parent = view.parent();
            if !parent.is_some_and(|parent| windows.get(&parent).is_some_and(|view| is_menu(view)))
            {
                self.say(FromScreen::Close { window: *window });
            }
        }
    }

    /// Those on this window, once it is elsewhere or of another size.
    fn menus_of(&self, number: u32) -> Vec<Retained<View>> {
        let windows = self.windows.borrow();
        let of = |view: &&Retained<View>| view.is_menu() && view.parent() == Some(number);
        windows.values().filter(of).cloned().collect()
    }

    fn window(&self, number: u32) -> Option<Retained<View>> {
        self.windows.borrow().get(&number).cloned()
    }

    fn follow(self: &Rc<Self>, order: Order) {
        match order {
            Order::Window(about) => {
                if let Some(view) = self.window(about.window) {
                    return view.is_now(about);
                }
                let number = about.window;
                let view = View::new(self.clone(), about, self.main);
                self.windows.borrow_mut().insert(number, view);
            }
            Order::Gone(number) => {
                let view = self.windows.borrow_mut().remove(&number);
                if let Some(view) = view {
                    view.goes();
                }
                self.is_in_the_dock();
            }
            Order::Show(picture) => {
                if let Some(view) = self.window(picture.window) {
                    view.show(picture);
                    self.is_in_the_dock();
                }
            }
            Order::Cursor(number, cursor) => {
                if let Some(view) = self.window(number) {
                    view.points_with(&cursor);
                }
            }
            Order::Wish(number, wish) => {
                if let Some(view) = self.window(number) {
                    view.grant(wish);
                }
            }
            Order::Copied(text) => self.clipboard.takes(&text),
            Order::NotCopied => beep(),
            Order::Paste(number) => self.pastes(number),
        }
    }

    /// With a window it is a program like any other. Without one nobody sees it.
    fn is_in_the_dock(&self) {
        let app = NSApplication::sharedApplication(self.main);
        let is_seen = self.windows.borrow().values().any(|view| view.is_shown());
        let policy = if is_seen {
            NSApplicationActivationPolicy::Regular
        } else {
            NSApplicationActivationPolicy::Accessory
        };
        if app.activationPolicy() != policy {
            app.setActivationPolicy(policy);
        }
    }

    /// The keys go to this window, or to none.
    fn focus(&self, window: Option<u32>) {
        // The user may have chosen another layout in another program.
        self.reads_keyboard();
        if window.is_some() {
            self.looks_at_clipboard();
        }
        self.focus.set(window);
        let mut held = self.held.borrow_mut();
        held.clear();
        let flags = NSEvent::modifierFlags_class();
        let is = |flag| flags.contains(flag);
        if window.is_some() {
            // Which of two is down is not said here. The next change of theirs says it.
            let ctrl = is(NSEventModifierFlags::Command) || is(NSEventModifierFlags::Control);
            let down = [
                (ctrl, 0x1),
                (is(NSEventModifierFlags::Shift), 0x2),
                (is(NSEventModifierFlags::Option), 0x20),
            ];
            let bits = down.iter().filter(|(down, _)| *down).map(|(_, bit)| bit);
            held.extend(keyboard::changing(bits.sum()));
        }
        let held = Held {
            keys: held.iter().copied().collect(),
            locks: Locks {
                caps: is(NSEventModifierFlags::CapsLock),
                // A Mac's number pad writes numbers, always.
                num: true,
            },
        };
        self.say(FromScreen::Focus { window, held });
    }

    fn key(&self, code: u32, down: bool, time: u32) {
        let changed = if down {
            self.held.borrow_mut().insert(code)
        } else {
            self.held.borrow_mut().remove(&code)
        };
        if changed {
            self.say(FromScreen::Key { code, down, time });
        }
    }

    /// A key that changes others went up or down.
    fn flags(&self, event: &NSEvent) {
        let time = time(event);
        if u32::from(event.keyCode()) == keyboard::CAPS_LOCK_HERE {
            // The Mac says when it turns on and off. Linux wants the key.
            self.key(keyboard::CAPS_LOCK, true, time);
            return self.key(keyboard::CAPS_LOCK, false, time);
        }
        let now = keyboard::changing(event.modifierFlags().0);
        let before: BTreeSet<_> = {
            let held = self.held.borrow();
            let changing = held.iter().filter(|code| keyboard::changes(**code));
            changing.copied().collect()
        };
        for code in before.difference(&now) {
            self.key(*code, false, time);
        }
        for code in now.difference(&before) {
            self.key(*code, true, time);
        }
    }

    fn reads_keyboard(&self) {
        let Some(keyboard) = keyboard::keyboard() else {
            return;
        };
        if *self.keyboard.borrow() != keyboard {
            self.keyboard.replace(keyboard.clone());
            self.say(FromScreen::Keyboard { keyboard });
        }
    }
}

/// Milliseconds, as all events of the Mac count them.
fn time(event: &NSEvent) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "it begins anew after 49 days"
    )]
    let time = (event.timestamp() * 1000.) as u64 as u32;
    time
}

/// How many points something is.
fn points(length: f64) -> u32 {
    length.round().clamp(1., 65_536.) as u32
}

fn scale(factor: f64) -> u32 {
    factor.round().clamp(1., 8.) as u32
}

/// The screens, that with the menu bar first. Empty if the Mac has none.
fn screens(main: MainThreadMarker) -> Vec<Screen> {
    let all = NSScreen::screens(main);
    let all = all.iter().map(|screen| {
        let size = screen.visibleFrame().size;
        Screen {
            size: Size {
                width: points(size.width),
                height: points(size.height),
            },
            scale: scale(screen.backingScaleFactor()),
            rate: u32::try_from(screen.maximumFramesPerSecond()).unwrap_or(60),
        }
    });
    all.collect()
}

/// Whether macOS asks this program to quit because the user logs out, or the Mac goes off.
fn session_ends() -> bool {
    /// `kAEQuitReason`: only then the event has it.
    const REASON: u32 = u32::from_be_bytes(*b"why?");
    let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent();
    event.is_some_and(|event| {
        // SAFETY: it takes the keyword, a number of four bytes, and returns a descriptor or none.
        let reason: Option<Retained<NSAppleEventDescriptor>> =
            unsafe { msg_send![&*event, attributeDescriptorForKeyword: REASON] };
        reason.is_some()
    })
}

define_class!(
    // SAFETY: NSObject has no rules for those made from it, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "HideCoreDesk"]
    #[ivars = Rc<Shared>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        /// The programs are asked to end. This one goes when they have, but it does not hold up the
        /// end of the user's session, with which Linux ends too.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            self.close_all();
            if session_ends() {
                NSApplicationTerminateReply::TerminateNow
            } else {
                NSApplicationTerminateReply::TerminateCancel
            }
        }

        #[unsafe(method(applicationDidChangeScreenParameters:))]
        fn has_other_screens(&self, _: &NSNotification) {
            let screens = screens(self.mtm());
            if !screens.is_empty() {
                self.ivars().say(FromScreen::Screens { screens });
            }
            for view in self.ivars().windows.borrow().values() {
                view.says_room();
            }
        }
    }

    impl Delegate {
        #[unsafe(method(hasOtherKeyboard:))]
        fn has_other_keyboard(&self, _: &NSNotification) {
            self.ivars().reads_keyboard();
        }

        /// The Mac's own menus, from the bar at the top.
        #[unsafe(method(opensMenu:))]
        fn opens_menu(&self, _: &NSNotification) {
            self.ivars().closes_menus();
        }

        #[unsafe(method(closeAll:))]
        fn close_all_of_them(&self, _: Option<&NSObject>) {
            self.close_all();
        }
    }
);

impl Delegate {
    fn new(shared: Rc<Shared>, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(shared);
        // SAFETY: NSObject's own `init`.
        unsafe { msg_send![super(this), init] }
    }

    fn close_all(&self) {
        let shared = self.ivars();
        shared.closes_menus();
        let windows = shared.windows.borrow();
        let windows = windows.iter().filter(|(_, view)| !view.is_menu());
        let mut windows: Vec<_> = windows.map(|(number, _)| *number).collect();
        windows.sort_unstable();
        for window in windows {
            shared.say(FromScreen::Close { window });
        }
    }
}

/// Shows windows until the process ends. `on` hears of all that the user does with them, on the main
/// thread, beginning with the [`FromScreen::Hello`]. The bytes are those that follow the message.
///
/// It must be called on the main thread, once. It only returns if there is nothing to show them on.
pub fn run(on: impl Fn(FromScreen, &[u8]) + 'static) -> Result<()> {
    let main = MainThreadMarker::new().ok_or("windows need the main thread")?;
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let screens = screens(main);
    if screens.is_empty() {
        return Err("this Mac has no screen".to_owned());
    }
    let keyboard = keyboard::keyboard().unwrap_or_default();
    let shared = Rc::new(Shared {
        on: Box::new(on),
        main,
        windows: RefCell::default(),
        focus: Cell::default(),
        held: RefCell::default(),
        keyboard: RefCell::new(keyboard.clone()),
        clipboard: Clipboard::default(),
    });
    let delegate = Delegate::new(shared.clone(), main);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setMainMenu(Some(&menu(&delegate, main)));
    // SAFETY: the delegate has those methods, and lives as long as the process: `app.run` stays.
    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        for (method, what) in [
            (
                sel!(hasOtherKeyboard:),
                NSTextInputContextKeyboardSelectionDidChangeNotification,
            ),
            (sel!(opensMenu:), NSMenuDidBeginTrackingNotification),
        ] {
            center.addObserver_selector_name_object(&delegate, method, Some(what), None);
        }
    }
    let _monitor = watch_command(shared.clone());
    shared.say(FromScreen::Hello {
        version: hidecore_desktop::VERSION,
        screens,
        keyboard,
    });
    SHARED.set(Some(shared));
    app.run();
    Ok(())
}

/// AppKit tells no view that a key was let go while ⌘ is down. It would stay down in Linux.
fn watch_command(shared: Rc<Shared>) -> Option<Retained<objc2::runtime::AnyObject>> {
    let watch = RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
        // SAFETY: AppKit's, alive while this runs.
        let seen = unsafe { event.as_ref() };
        if seen.modifierFlags().contains(NSEventModifierFlags::Command)
            && let Some(code) = keyboard::code(seen.keyCode(), keyboard::is_iso())
        {
            shared.key(code, false, time(seen));
        }
        event.as_ptr()
    });
    // SAFETY: the block gives back the event that it got.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyUp, &watch) }
}

/// Only what is the computer's to do. All other keys with ⌘ are the program's, see [`View`].
fn menu(delegate: &Delegate, main: MainThreadMarker) -> Retained<NSMenu> {
    let item = |menu: &NSMenu, title: &str, action, key: &str| {
        // SAFETY: each action is one of AppKit's own, or `closeAll:` of `delegate`.
        unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        }
    };
    let bar = NSMenu::new(main);
    let add = |title: &str| {
        let title = NSString::from_str(title);
        let menu = NSMenu::initWithTitle(NSMenu::alloc(main), &title);
        let head = NSMenuItem::new(main);
        head.setSubmenu(Some(&menu));
        bar.addItem(&head);
        menu
    };
    let own = add("Linux Programs");
    item(&own, "Hide Linux Programs", sel!(hide:), "h");
    item(&own, "Hide Others", sel!(hideOtherApplications:), "");
    own.addItem(&NSMenuItem::separatorItem(main));
    let all = item(&own, "Close All Windows", sel!(closeAll:), "");
    // SAFETY: `delegate` lives as long as the process.
    unsafe { all.setTarget(Some(delegate)) };
    let window = add("Window");
    item(&window, "Minimize", sel!(performMiniaturize:), "m");
    item(&window, "Full Screen", sel!(toggleFullScreen:), "");
    NSApplication::sharedApplication(main).setWindowsMenu(Some(&window));
    bar
}
