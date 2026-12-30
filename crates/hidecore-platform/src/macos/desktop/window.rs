//! One native window of a Linux program's.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use dispatch2::{DispatchQueue, DispatchTime};
use hidecore_desktop::{Button, Edge, FromScreen, Place, Pointer, Room, Size, Window, Wish};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, available, define_class,
    msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSCursor, NSEvent, NSEventModifierFlags,
    NSEventPhase, NSEventType, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowDelegate,
    NSWindowOcclusionState, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSNotification, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString,
};
use objc2_quartz_core::{CADisplayLink, CALayer, CATransaction};

use super::cursor::Cursor;
use super::surface::Shown;
use super::{Picture, Shared, keyboard, points, scale, time};

/// Without a refresh of the screen to go by, before macOS 14.
const REFRESH: std::time::Duration = std::time::Duration::from_millis(16);

/// A window smaller than this cannot be grabbed.
const LEAST: f64 = 32.;

/// What a program was last told that its window is to be.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wanted {
    size: Size,
    scale: u32,
    active: bool,
    maximized: bool,
    fullscreen: bool,
    resizing: bool,
}

pub(super) struct State {
    number: u32,
    shared: Rc<Shared>,
    about: RefCell<Window>,
    /// The layer that has the picture.
    layer: Retained<CALayer>,
    link: OnceCell<Retained<CADisplayLink>>,
    /// The screen reads from it until the next one is there.
    shown: RefCell<Option<Shown>>,
    /// In points.
    size: Cell<Size>,
    /// Of a menu, from its parent.
    place: Cell<Place>,
    /// What its menus may cover, as the program knows it.
    room: Cell<Option<Room>>,
    /// Shown, and not yet said so.
    taken: Cell<Option<u64>>,
    wanted: Cell<Option<Wanted>>,
    /// How often it was told.
    told: Cell<u64>,
    /// The size changes because the program has it so.
    is_fitting: Cell<bool>,
    maximized: Cell<bool>,
    /// Where it was before.
    before: Cell<Option<NSRect>>,
    is_full: Cell<bool>,
    cursor: RefCell<Retained<NSCursor>>,
    /// Where the pointer is, as the program knows it.
    at: Cell<Option<(f64, f64)>>,
    /// The buttons that the program knows are down.
    down: RefCell<Vec<Button>>,
    pressed: RefCell<Option<Retained<NSEvent>>>,
    pulled: Cell<Option<Pulled>>,
}

/// The user pulls at an edge that the program drew.
#[derive(Clone, Copy)]
struct Pulled {
    edge: Edge,
    /// Where the pointer and the window were as it began, on the screen.
    from: NSPoint,
    frame: NSRect,
}

define_class!(
    // SAFETY: NSWindow may be made from, and this one has no `Drop`.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "HideCoreLinuxWindow"]
    struct Native;

    impl Native {
        /// Also without a title bar of the Mac's, unlike other windows.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            true
        }

        /// A press on the bar that the Mac draws is not the program's, and it is to close what is open.
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            let kind = event.r#type();
            let is_press = [
                NSEventType::LeftMouseDown,
                NSEventType::RightMouseDown,
                NSEventType::OtherMouseDown,
            ]
            .contains(&kind);
            if is_press && !contains(self.contentLayoutRect(), event.locationInWindow()) {
                let shared = super::SHARED.with_borrow(Clone::clone);
                if let Some(shared) = shared {
                    shared.closes_menus();
                }
            }
            // SAFETY: NSWindow's own, which takes an event.
            unsafe { msg_send![super(self), sendEvent: event] }
        }
    }
);

define_class!(
    // SAFETY: NSView may be made from, and this one has no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "HideCoreLinuxView"]
    #[ivars = State]
    pub(super) struct View;

    unsafe impl NSObjectProtocol for View {}

    impl View {
        /// From the top left, as Linux counts.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        /// A menu's window never has the keys, and a press on it counts all the same.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            self.is_menu()
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.key(event, true);
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            self.key(event, false);
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            self.ivars().shared.flags(event);
        }

        /// Shortcuts come here before they go to the menu.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            self.takes(event)
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.points_at(event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.points_at(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            // While a button is down it is still this window's.
            if self.ivars().down.borrow().is_empty() {
                self.points_elsewhere(time(event));
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            match self.ivars().pulled.get() {
                Some(pulled) => self.pull(pulled),
                None => self.points_at(event),
            }
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.points_at(event);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.points_at(event);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().pressed.replace(Some(objc2::Message::retain(event)));
            self.presses(event, Button::Left);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.ivars().pressed.replace(None);
            if self.ivars().pulled.take().is_some() {
                self.configure();
            }
            self.lets_go(event, Button::Left);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.takes_keys();
            self.presses(event, Button::Right);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.lets_go(event, Button::Right);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if let Some(button) = other_button(event) {
                self.presses(event, button);
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if let Some(button) = other_button(event) {
                self.lets_go(event, button);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.scrolls(event);
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &self.ivars().cursor.borrow());
        }

        #[unsafe(method(refresh:))]
        fn refresh(&self, _: &NSObject) {
            self.was_taken();
        }
    }

    unsafe impl NSWindowDelegate for View {
        /// The program closes it, if it wants to.
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _: &NSWindow) -> bool {
            let window = self.ivars().number;
            self.ivars().shared.say(FromScreen::Close { window });
            false
        }

        #[unsafe(method(windowShouldZoom:toFrame:))]
        fn should_zoom(&self, _: &NSWindow, _: NSRect) -> bool {
            self.maximize(!self.ivars().maximized.get());
            false
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn is_key(&self, _: &NSNotification) {
            self.configure();
            self.ivars().shared.focus(Some(self.ivars().number));
        }

        #[unsafe(method(windowDidResignKey:))]
        fn is_not_key(&self, _: &NSNotification) {
            let state = self.ivars();
            // What is still down is let go elsewhere.
            state.down.borrow_mut().clear();
            state.pulled.set(None);
            self.configure();
            // Another one of ours may have it already.
            if state.shared.focus.get() == Some(state.number) {
                state.shared.focus(None);
            }
        }

        #[unsafe(method(windowWillStartLiveResize:))]
        fn will_resize(&self, _: &NSNotification) {
            self.ivars().maximized.set(false);
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _: &NSNotification) {
            if !self.ivars().is_fitting.get() {
                self.configure();
            }
            self.says_room();
            // The Mac moves them along with a window that is moved, not with one that grows.
            for menu in self.ivars().shared.menus_of(self.ivars().number) {
                menu.lies();
            }
        }

        #[unsafe(method(windowDidMove:))]
        fn did_move(&self, _: &NSNotification) {
            self.says_room();
        }

        #[unsafe(method(windowDidChangeScreen:))]
        fn did_change_screen(&self, _: &NSNotification) {
            self.says_room();
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn has_resized(&self, _: &NSNotification) {
            self.configure();
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn is_full(&self, _: &NSNotification) {
            self.ivars().is_full.set(true);
            self.configure();
            self.says_room();
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn is_not_full(&self, _: &NSNotification) {
            self.ivars().is_full.set(false);
            self.configure();
            self.says_room();
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn is_on_another_screen(&self, _: &NSNotification) {
            self.configure();
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn is_covered_or_not(&self, _: &NSNotification) {
            self.waits_for_refresh();
        }
    }
);

impl View {
    /// Not on the screen before its first picture.
    pub(super) fn new(shared: Rc<Shared>, about: Window, main: MainThreadMarker) -> Retained<Self> {
        let nothing = Size {
            width: 1,
            height: 1,
        };
        let place = NSRect::new(NSPoint::ZERO, NSSize::new(1., 1.));
        let this = Self::alloc(main).set_ivars(State {
            number: about.window,
            shared,
            about: RefCell::new(about),
            layer: CALayer::layer(),
            link: OnceCell::new(),
            shown: RefCell::default(),
            size: Cell::new(nothing),
            place: Cell::default(),
            room: Cell::default(),
            taken: Cell::default(),
            wanted: Cell::default(),
            told: Cell::default(),
            is_fitting: Cell::default(),
            maximized: Cell::default(),
            before: Cell::default(),
            is_full: Cell::default(),
            cursor: RefCell::new(NSCursor::arrowCursor()),
            at: Cell::default(),
            down: RefCell::default(),
            pressed: RefCell::default(),
            pulled: Cell::default(),
        });
        // SAFETY: NSView's own.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: place] };
        let state = this.ivars();
        // A layer of ours from the start: AppKit leaves it and what is in it alone.
        let whole = CALayer::layer();
        whole.setGeometryFlipped(true);
        whole.addSublayer(&state.layer);
        this.setLayer(Some(&whole));
        this.setWantsLayer(true);
        let all = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInActiveApp
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: its owner is the view, which outlives it, and it has nothing else with it.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                place,
                all,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);

        let style = style(&state.about.borrow());
        let kind = NSBackingStoreType::Buffered;
        let is_menu = this.is_menu();
        // SAFETY: NSWindow's own, and it is not released when it closes: `Retained` holds it.
        let window: Retained<NSWindow> = unsafe {
            let window: Retained<NSWindow> = if is_menu {
                // Without a bar, and so one that never gets the keys: the window below keeps them.
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(main),
                    place,
                    style,
                    kind,
                    false,
                )
            } else {
                let window: Retained<Native> = msg_send![
                    Native::alloc(main),
                    initWithContentRect: place,
                    styleMask: style,
                    backing: kind,
                    defer: false,
                ];
                window.into_super()
            };
            window.setReleasedWhenClosed(false);
            window
        };
        window.setContentView(Some(&this));
        window.makeFirstResponder(Some(&this));
        window.setCollectionBehavior(if is_menu {
            NSWindowCollectionBehavior::FullScreenAuxiliary
        } else {
            NSWindowCollectionBehavior::FullScreenPrimary
        });
        if is_menu {
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.setHasShadow(true);
        }
        window.setTabbingMode(objc2_app_kit::NSWindowTabbingMode::Disallowed);
        window.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        // The view lives as long as its number is known, and the window with it.
        KEPT.with_borrow_mut(|kept| kept.push((state.number, window)));
        this.follows_about();
        this
    }

    fn native(&self) -> Option<Retained<NSWindow>> {
        self.window()
    }

    pub(super) fn is_menu(&self) -> bool {
        self.ivars().about.borrow().is_menu
    }

    pub(super) fn parent(&self) -> Option<u32> {
        self.ivars().about.borrow().parent
    }

    pub(super) fn is_shown(&self) -> bool {
        self.ivars().shown.borrow().is_some()
    }

    /// Something of it is different.
    pub(super) fn is_now(&self, about: Window) {
        // What it is stays, whatever is said.
        let is_menu = self.is_menu();
        let about = Window { is_menu, ..about };
        let had_own_bar = self.ivars().about.replace(about).has_own_bar;
        let is_bar_other = had_own_bar != self.ivars().about.borrow().has_own_bar;
        if let Some(window) = self.native()
            && is_bar_other
            && !is_menu
            && !self.ivars().is_full.get()
        {
            window.setStyleMask(style(&self.ivars().about.borrow()));
            window.makeFirstResponder(Some(self));
        }
        self.follows_about();
        if is_bar_other && !is_menu && self.is_shown() {
            self.fit(self.ivars().size.get());
        }
    }

    fn follows_about(&self) {
        let Some(window) = self.native() else { return };
        let about = self.ivars().about.borrow();
        let title = match &about.machine {
            Some(machine) if about.title.is_empty() => machine.clone(),
            Some(machine) => format!("{} — {machine}", about.title),
            None => about.title.clone(),
        };
        window.setTitle(&NSString::from_str(&title));
        let size = |size: Size| NSSize::new(size.width.into(), size.height.into());
        window.setContentMinSize(about.least.map_or(NSSize::new(LEAST, LEAST), size));
        window.setContentMaxSize(about.most.map_or(NSSize::new(65_536., 65_536.), size));
        let is_own = about.has_own_bar || about.is_menu;
        // What the program leaves empty at its corners is not to be black.
        window.setOpaque(!is_own);
        let background = if is_own {
            NSColor::clearColor()
        } else {
            NSColor::windowBackgroundColor()
        };
        window.setBackgroundColor(Some(&background));
    }

    /// The window is no more.
    pub(super) fn goes(&self) {
        let state = self.ivars();
        if let Some(link) = state.link.get() {
            // It holds on to the view until then.
            link.invalidate();
        }
        if let Some(window) = self.native() {
            window.setDelegate(None);
            window.makeFirstResponder(None);
            if let Some(parent) = window.parentWindow() {
                parent.removeChildWindow(&window);
            }
            window.orderOut(None);
            if state.shared.focus.get() == Some(state.number) {
                state.shared.focus.set(None);
            }
        }
        let number = state.number;
        // Not at once: on a Mac with a Touch Bar AppKit still looks at its views until the screen's
        // next refresh.
        let _ = DispatchQueue::main().after(soon(REFRESH * 10), move || {
            KEPT.with_borrow_mut(|kept| kept.retain(|(kept, _)| *kept != number));
        });
    }

    pub(super) fn show(&self, picture: Picture) {
        let state = self.ivars();
        let Some(window) = self.native() else { return };
        let count = f64::from(picture.scale);
        let (width, height) = (
            f64::from(picture.width) / count,
            f64::from(picture.height) / count,
        );
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let layer = &state.layer;
        // SAFETY: a surface is one of the things that a layer shows.
        unsafe { layer.setContents(Some(&***picture.pixels.0)) };
        layer.setContentsScale(count);
        layer.setOpaque(picture.opaque);
        layer.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, height)));
        CATransaction::commit();
        let is_first = state.shown.replace(Some(picture.pixels)).is_none();
        state.taken.set(Some(picture.number));
        let size = Size {
            width: points(width),
            height: points(height),
        };
        let was = state.size.replace(size);
        if let Some(place) = picture.place {
            let was_at = state.place.replace(place);
            if is_first {
                self.opens(&window);
            } else if (size, place) != (was, was_at) {
                self.lies();
            }
        } else if is_first {
            self.appears(&window, size);
        } else if size != was
            && picture.answers >= state.told.get()
            && !window.inLiveResize()
            && state.pulled.get().is_none()
            && !state.is_full.get()
        {
            self.fit(size);
        }
        if size != was && (state.about.borrow().has_own_bar || self.is_menu()) {
            // It goes by what the program draws.
            window.invalidateShadow();
        }
        self.waits_for_refresh();
    }

    fn appears(&self, window: &NSWindow, size: Size) {
        let state = self.ivars();
        self.fit(size);
        // New windows are made for the first screen.
        let first = super::screens(self.mtm())
            .first()
            .map(|screen| screen.scale);
        state.wanted.set(Some(Wanted {
            size,
            scale: first.unwrap_or(1),
            active: false,
            maximized: false,
            fullscreen: false,
            resizing: false,
        }));
        let parent = state.about.borrow().parent;
        let parent = parent.and_then(|parent| state.shared.window(parent)?.native());
        if let Some(parent) = parent.filter(|parent| parent.isVisible()) {
            let (of, its) = (parent.frame(), window.frame());
            window.setFrameOrigin(NSPoint::new(
                of.origin.x + (of.size.width - its.size.width) / 2.,
                of.origin.y + (of.size.height - its.size.height) / 2.,
            ));
            // SAFETY: neither is a child of the other's yet.
            unsafe { parent.addChildWindow_ordered(window, NSWindowOrderingMode::Above) };
        } else {
            window.center();
            CASCADE.with(|at| {
                at.set(window.cascadeTopLeftFromPoint(at.get()));
            });
        }
        // First, or the menu bar stays with the program that was in front.
        state.shared.is_in_the_dock();
        window.makeKeyAndOrderFront(None);
        let app = NSApplication::sharedApplication(self.mtm());
        #[expect(deprecated, reason = "what takes its place needs macOS 14")]
        app.activateIgnoringOtherApps(true);
        self.says_room();
    }

    /// The window that this menu is on.
    fn below(&self) -> Option<Retained<Self>> {
        self.ivars().shared.window(self.parent()?)
    }

    /// A menu, over the window that it was opened from, which keeps the keys.
    fn opens(&self, window: &NSWindow) {
        let state = self.ivars();
        let Some(below) = self.below() else { return };
        // The program knows that it is on the same screen.
        if let Some(wanted) = below.ivars().wanted.get() {
            state.wanted.set(Some(Wanted {
                size: state.size.get(),
                active: false,
                maximized: false,
                fullscreen: false,
                resizing: false,
                ..wanted
            }));
        }
        self.lies();
        if let Some(below) = below.native() {
            // SAFETY: neither is a child of the other's yet.
            unsafe { below.addChildWindow_ordered(window, NSWindowOrderingMode::Above) };
        }
    }

    /// Puts a menu where the program has it.
    fn lies(&self) {
        let state = self.ivars();
        let (Some(window), Some(below)) = (self.native(), self.below()) else {
            return;
        };
        let Some(content) = below.on_screen() else {
            return;
        };
        let (place, size) = (state.place.get(), state.size.get());
        let frame = hangs(content, place, size);
        state.is_fitting.set(true);
        window.setFrame_display(frame, true);
        state.is_fitting.set(false);
        if let Some(mut wanted) = state.wanted.get() {
            wanted.size = size;
            state.wanted.set(Some(wanted));
        }
    }

    /// Where its content is on the screen, as the Mac counts.
    fn on_screen(&self) -> Option<NSRect> {
        let window = self.native()?;
        Some(window.convertRectToScreen(self.convertRect_toView(self.bounds(), None)))
    }

    /// Tells the program where menus of this window may be, if that is news.
    pub(super) fn says_room(&self) {
        let state = self.ivars();
        if self.is_menu() || !self.is_shown() {
            return;
        }
        let screen = self.native().and_then(|window| window.screen());
        // While a window is minimized or moves to another screen it may have none.
        let (Some(screen), Some(content)) = (screen, self.on_screen()) else {
            return;
        };
        let free = if state.is_full.get() {
            screen.frame()
        } else {
            screen.visibleFrame()
        };
        let room = room(content, free);
        if state.room.replace(Some(room)) != Some(room) {
            let window = state.number;
            state.shared.say(FromScreen::Room { window, room });
        }
    }

    /// A press with the right button opens a menu as well where the keys were not yet.
    fn takes_keys(&self) {
        let Some(window) = self.native() else { return };
        if !self.is_menu() && !window.isKeyWindow() {
            window.makeKeyAndOrderFront(None);
            let app = NSApplication::sharedApplication(self.mtm());
            #[expect(deprecated, reason = "what takes its place needs macOS 14")]
            app.activateIgnoringOtherApps(true);
        }
    }

    /// Gives the window the size of the picture, and leaves its top left where it is.
    fn fit(&self, size: Size) {
        let Some(window) = self.native() else { return };
        let state = self.ivars();
        let content = NSRect::new(
            NSPoint::ZERO,
            NSSize::new(size.width.into(), size.height.into()),
        );
        let mut frame = window.frameRectForContentRect(content);
        let is = window.frame();
        frame.origin.x = is.origin.x;
        frame.origin.y = is.origin.y + is.size.height - frame.size.height;
        state.is_fitting.set(true);
        window.setFrame_display(frame, true);
        state.is_fitting.set(false);
        if let Some(mut wanted) = state.wanted.get() {
            // The program has it already.
            wanted.size = size;
            state.wanted.set(Some(wanted));
        }
    }

    /// Tells the program how its window is to be, if that is news.
    fn configure(&self) {
        let state = self.ivars();
        let (Some(window), Some(was)) = (self.native(), state.wanted.get()) else {
            return;
        };
        let size = self.bounds().size;
        let wanted = Wanted {
            size: Size {
                width: points(size.width),
                height: points(size.height),
            },
            scale: scale(window.backingScaleFactor()),
            active: window.isKeyWindow(),
            maximized: state.maximized.get(),
            fullscreen: state.is_full.get(),
            resizing: window.inLiveResize() || state.pulled.get().is_some(),
        };
        if wanted == was {
            return;
        }
        state.wanted.set(Some(wanted));
        let number = state.told.get() + 1;
        state.told.set(number);
        state.shared.say(FromScreen::Configure {
            window: state.number,
            number,
            size: Some(wanted.size),
            scale: wanted.scale,
            active: wanted.active,
            maximized: wanted.maximized,
            fullscreen: wanted.fullscreen,
            resizing: wanted.resizing,
        });
    }

    fn waits_for_refresh(&self) {
        let state = self.ivars();
        if state.taken.get().is_none() {
            return;
        }
        if !available!(macos = 14.0) {
            let (shared, number) = (Rc::downgrade(&state.shared), state.number);
            let later = move || {
                let view = shared.upgrade().and_then(|shared| shared.window(number));
                if let Some(view) = view {
                    view.was_taken();
                }
            };
            return after(REFRESH, later);
        }
        let link = state.link.get_or_init(|| {
            // SAFETY: the view has `refresh:`, which takes one object. The link holds on to it
            // until `goes`.
            unsafe {
                let link = self.displayLinkWithTarget_selector(self, sel!(refresh:));
                link.addToRunLoop_forMode(&NSRunLoop::currentRunLoop(), NSRunLoopCommonModes);
                link
            }
        });
        link.setPaused(false);
    }

    /// The screen was drawn anew.
    fn was_taken(&self) {
        let state = self.ivars();
        if let Some(link) = state.link.get() {
            link.setPaused(true);
        }
        let is_seen = |window: Retained<NSWindow>| {
            window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible)
        };
        if !self.native().is_some_and(is_seen) {
            // The program rests until somebody sees it.
            return;
        }
        if let Some(number) = state.taken.take() {
            let window = state.number;
            state.shared.say(FromScreen::Taken { window, number });
        }
    }

    pub(super) fn points_with(&self, cursor: &Cursor) {
        let cursor = cursor.made();
        if self.ivars().at.get().is_some() {
            cursor.set();
        }
        self.ivars().cursor.replace(cursor);
        if let Some(window) = self.native() {
            window.invalidateCursorRectsForView(self);
        }
    }

    /// What the program asks the computer to do.
    pub(super) fn grant(&self, wish: Wish) {
        let state = self.ivars();
        let Some(window) = self.native().filter(|_| !self.is_menu()) else {
            return;
        };
        match wish {
            Wish::Move => {
                let pressed = state.pressed.borrow().clone();
                if let Some(event) = pressed {
                    state.down.borrow_mut().retain(|down| *down != Button::Left);
                    state.maximized.set(false);
                    window.performWindowDragWithEvent(&event);
                }
            }
            Wish::Resize { edge } => {
                if state.pressed.borrow().is_some() && !state.is_full.get() {
                    state.down.borrow_mut().retain(|down| *down != Button::Left);
                    state.maximized.set(false);
                    state.pulled.set(Some(Pulled {
                        edge,
                        from: NSEvent::mouseLocation(),
                        frame: window.frame(),
                    }));
                }
            }
            Wish::Minimize => window.miniaturize(None),
            Wish::Maximize { on } => self.maximize(on),
            Wish::Fullscreen { on } => {
                if on != state.is_full.get() {
                    window.toggleFullScreen(None);
                }
            }
        }
    }

    fn maximize(&self, on: bool) {
        let state = self.ivars();
        let Some(window) = self.native() else { return };
        if on == state.maximized.get() || state.is_full.get() {
            return;
        }
        let to = if on {
            state.before.set(Some(window.frame()));
            window.screen().map(|screen| screen.visibleFrame())
        } else {
            state.before.take()
        };
        let Some(to) = to else { return };
        state.maximized.set(on);
        window.setFrame_display(to, true);
        self.configure();
    }

    fn pull(&self, pulled: Pulled) {
        let Some(window) = self.native() else { return };
        let now = NSEvent::mouseLocation();
        let moved = (now.x - pulled.from.x, now.y - pulled.from.y);
        let (least, most) = (window.contentMinSize(), window.contentMaxSize());
        // Only windows without a bar of the Mac's are pulled so: all of it is its content.
        let to = resized(pulled.frame, pulled.edge, moved, least, most);
        window.setFrame_display(to, true);
    }

    /// Whether a shortcut is the program's, and then it has it.
    fn takes(&self, event: &NSEvent) -> bool {
        let shared = &self.ivars().shared;
        let flags = event.modifierFlags();
        let is_command = flags.contains(NSEventModifierFlags::Command);
        let is_shortcut = is_command || flags.contains(NSEventModifierFlags::Control);
        if !is_shortcut || shared.focus.get() != Some(self.ivars().number) {
            return false;
        }
        let letter = event.charactersIgnoringModifiers();
        let letter = letter.map(|letter| letter.to_string()).unwrap_or_default();
        // Hide, minimize, and the next window are the Mac's.
        if is_command && matches!(letter.as_str(), "h" | "m" | "`") {
            return false;
        }
        shared.looks_at_clipboard();
        self.key(event, true);
        true
    }

    fn key(&self, event: &NSEvent, down: bool) {
        // The program repeats keys by itself.
        if down {
            if event.isARepeat() {
                return;
            }
            self.ivars().shared.changes(event);
        }
        if let Some(code) = keyboard::code(event.keyCode(), keyboard::is_iso()) {
            self.ivars().shared.key(code, down, time(event));
        }
    }

    fn mouse(&self, pointer: Pointer, time: u32) {
        let window = self.ivars().number;
        self.ivars().shared.say(FromScreen::Pointer {
            window,
            pointer,
            time,
        });
    }

    fn points_at(&self, event: &NSEvent) {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let at = (at.x, at.y);
        if self.ivars().at.replace(Some(at)) != Some(at) {
            self.mouse(Pointer::At { x: at.0, y: at.1 }, time(event));
        }
    }

    fn points_elsewhere(&self, time: u32) {
        if self.ivars().at.take().is_some() {
            self.mouse(Pointer::Left, time);
        }
    }

    fn presses(&self, event: &NSEvent, button: Button) {
        // Something may have opened or closed under the pointer: it is said again where that is.
        self.ivars().at.set(None);
        self.points_at(event);
        // An entry of a menu, or the middle button, may paste.
        self.ivars().shared.looks_at_clipboard();
        self.ivars().shared.changes(event);
        self.ivars().down.borrow_mut().push(button);
        self.mouse(Pointer::Button { button, down: true }, time(event));
    }

    fn lets_go(&self, event: &NSEvent, button: Button) {
        let down = &self.ivars().down;
        let known = down.borrow().contains(&button);
        if !known {
            return;
        }
        self.points_at(event);
        down.borrow_mut().retain(|down| *down != button);
        let let_go = Pointer::Button {
            button,
            down: false,
        };
        self.mouse(let_go, time(event));
        // It may have been pulled out of the window.
        let (at, size) = (self.ivars().at.get(), self.bounds().size);
        let is_in = |(x, y)| (0. ..size.width).contains(&x) && (0. ..size.height).contains(&y);
        if down.borrow().is_empty() && !at.is_some_and(is_in) {
            self.points_elsewhere(time(event));
        }
    }

    fn scrolls(&self, event: &NSEvent) {
        /// Points for a line, as a wheel counts.
        const LINE: f64 = 15.;
        // The Mac's own rolling on: Linux programs do it by themselves.
        if event.momentumPhase() != NSEventPhase::None {
            return;
        }
        self.points_at(event);
        self.ivars().shared.changes(event);
        let fine = event.hasPreciseScrollingDeltas();
        let by = if fine { 1. } else { LINE };
        let (x, y) = (-event.scrollingDeltaX() * by, -event.scrollingDeltaY() * by);
        let time = time(event);
        if x != 0. || y != 0. {
            self.mouse(Pointer::Scroll { x, y, fine }, time);
        }
        if event
            .phase()
            .intersects(NSEventPhase::Ended | NSEventPhase::Cancelled)
        {
            self.mouse(Pointer::ScrollEnd, time);
        }
    }
}

thread_local! {
    /// The windows, by their numbers. A view only knows the way to its own.
    static KEPT: RefCell<Vec<(u32, Retained<NSWindow>)>> = const { RefCell::new(Vec::new()) };
    /// Where the next one goes.
    static CASCADE: Cell<NSPoint> = const { Cell::new(NSPoint::ZERO) };
}

fn soon(wait: std::time::Duration) -> DispatchTime {
    DispatchTime::try_from(wait).expect("not that long")
}

/// On the main thread, where this is called too.
fn after(wait: std::time::Duration, what: impl FnOnce() + 'static) {
    struct Here<T>(T);
    // SAFETY: the main queue runs it on the main thread, from which it comes.
    unsafe impl<T> Send for Here<T> {}
    assert!(MainThreadMarker::new().is_some());
    let what = Here(what);
    let _ = DispatchQueue::main().after(soon(wait), move || {
        let Here(what) = { what };
        what();
    });
}

fn contains(rect: NSRect, at: NSPoint) -> bool {
    let (from, size) = (rect.origin, rect.size);
    (from.x..from.x + size.width).contains(&at.x) && (from.y..from.y + size.height).contains(&at.y)
}

/// The frame of a menu that is this far from the top left of its parent's content. The Mac counts from
/// the bottom left.
fn hangs(content: NSRect, place: Place, size: Size) -> NSRect {
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let top = content.origin.y + content.size.height;
    NSRect::new(
        NSPoint::new(
            content.origin.x + f64::from(place.x),
            top - f64::from(place.y) - height,
        ),
        NSSize::new(width, height),
    )
}

/// What of the screen is free, from the top left of a window's content.
fn room(content: NSRect, free: NSRect) -> Room {
    let top = |rect: NSRect| rect.origin.y + rect.size.height;
    Room {
        x: (free.origin.x - content.origin.x).round() as i32,
        y: (top(content) - top(free)).round() as i32,
        width: points(free.size.width),
        height: points(free.size.height),
    }
}

fn style(about: &Window) -> NSWindowStyleMask {
    if about.is_menu {
        return NSWindowStyleMask::Borderless;
    }
    let all = NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    if about.has_own_bar {
        all
    } else {
        all | NSWindowStyleMask::Titled
    }
}

fn other_button(event: &NSEvent) -> Option<Button> {
    match event.buttonNumber() {
        2 => Some(Button::Middle),
        3 => Some(Button::Back),
        4 => Some(Button::Forward),
        _ => None,
    }
}

/// Where a window is once its edge was pulled this far. The Mac counts from the bottom left.
fn resized(from: NSRect, edge: Edge, moved: (f64, f64), least: NSSize, most: NSSize) -> NSRect {
    let is_left = matches!(edge, Edge::Left | Edge::TopLeft | Edge::BottomLeft);
    let is_right = matches!(edge, Edge::Right | Edge::TopRight | Edge::BottomRight);
    let is_top = matches!(edge, Edge::Top | Edge::TopLeft | Edge::TopRight);
    let is_bottom = matches!(edge, Edge::Bottom | Edge::BottomLeft | Edge::BottomRight);
    let one =
        |start: f64, length: f64, moved: f64, low: bool, high: bool, least: f64, most: f64| {
            if low {
                let new = (length - moved).min(most).max(least);
                (start + length - new, new)
            } else if high {
                (start, (length + moved).min(most).max(least))
            } else {
                (start, length)
            }
        };
    let (at, size) = (from.origin, from.size);
    let (x, width) = one(
        at.x,
        size.width,
        moved.0,
        is_left,
        is_right,
        least.width,
        most.width,
    );
    let (y, height) = one(
        at.y,
        size.height,
        moved.1,
        is_bottom,
        is_top,
        least.height,
        most.height,
    );
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_hangs_from_the_top_left_and_has_the_room_of_the_screen() {
        let rect =
            |x, y, width, height| NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        // A window whose content ends 100 points below the menu bar of a screen that has a Dock.
        let content = rect(200., 300., 400., 500.);
        let free = rect(0., 80., 1440., 820.);
        let place = Place { x: 20, y: -10 };
        let size = Size {
            width: 150,
            height: 200,
        };
        assert_eq!(hangs(content, place, size), rect(220., 610., 150., 200.));
        let room = room(content, free);
        assert_eq!((room.x, room.y), (-200, -100));
        assert_eq!((room.width, room.height), (1440, 820));
        // What is as far up as there is room ends at the menu bar.
        let highest = Place { x: 0, y: room.y };
        let frame = hangs(content, highest, size);
        assert_eq!(frame.origin.y + frame.size.height, 900.);
    }

    #[test]
    fn an_edge_that_is_pulled_leaves_the_other_where_it_is() {
        let rect =
            |x, y, width, height| NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        let from = rect(100., 100., 400., 300.);
        let (least, most) = (NSSize::new(200., 200.), NSSize::new(1000., 1000.));
        let pull = |edge, moved| resized(from, edge, moved, least, most);
        assert_eq!(pull(Edge::Right, (50., 9.)), rect(100., 100., 450., 300.));
        assert_eq!(pull(Edge::Left, (50., 9.)), rect(150., 100., 350., 300.));
        // Down is less.
        assert_eq!(
            pull(Edge::BottomRight, (10., -20.)),
            rect(100., 80., 410., 320.)
        );
        assert_eq!(
            pull(Edge::TopLeft, (-10., 20.)),
            rect(90., 100., 410., 320.)
        );
        // Not smaller than the program wants, and its right edge stays.
        assert_eq!(pull(Edge::Left, (900., 0.)), rect(300., 100., 200., 300.));
    }
}
