//! A whole computer in a window: a virtual machine that starts from its own disk as a
//! computer does, with a screen, a keyboard, a pointer and sound (ADR 0042).
//!
//! It takes the whole process: AppKit wants the main thread, the window shows only a machine
//! of its own process, and what goes wrong here takes nothing else with it. [`run`] ends with
//! the machine. A [`Remote`] tells it what to do, from any thread.

use std::cell::{Cell, RefCell};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, available, define_class,
    msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSBackingStoreType, NSMenu, NSMenuItem, NSWindow,
    NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{
    NSArray, NSData, NSError, NSFileHandle, NSNotification, NSPoint, NSRect, NSSize, NSString,
};
use objc2_virtualization::{
    VZEFIBootLoader, VZEFIVariableStore, VZEFIVariableStoreInitializationOptions,
    VZFileHandleSerialPortAttachment, VZFileSerialPortAttachment, VZGenericMachineIdentifier,
    VZGenericPlatformConfiguration, VZHostAudioOutputStreamSink, VZNATNetworkDeviceAttachment,
    VZSpiceAgentPortAttachment, VZUSBKeyboardConfiguration,
    VZUSBScreenCoordinatePointingDeviceConfiguration, VZVirtioConsoleDeviceConfiguration,
    VZVirtioConsoleDeviceSerialPortConfiguration, VZVirtioConsolePortConfiguration,
    VZVirtioEntropyDeviceConfiguration, VZVirtioGraphicsDeviceConfiguration,
    VZVirtioGraphicsScanoutConfiguration, VZVirtioNetworkDeviceConfiguration,
    VZVirtioSoundDeviceConfiguration, VZVirtioSoundDeviceOutputStreamConfiguration,
    VZVirtioTraditionalMemoryBalloonDeviceConfiguration, VZVirtualMachine,
    VZVirtualMachineConfiguration, VZVirtualMachineDelegate, VZVirtualMachineView,
};

use super::vm::{Disk, Result, Share, describe, drive, guarded, shared, url};

/// How long the system inside may take to end, once it was asked to. hideOS asks its user
/// first, and goes on by itself after a minute.
const GRACE: Duration = Duration::from_secs(90);

/// What to start, and with which devices.
#[derive(Clone, Debug)]
pub struct Computer {
    /// The window's title.
    pub name: String,
    pub cpus: usize,
    /// Bytes. All of it is the machine's while it runs.
    pub memory: u64,
    /// The first is the one it starts from.
    pub disks: Vec<Disk>,
    pub shares: Vec<Share>,
    /// Ways to talk to what is inside.
    pub ports: Vec<Port>,
    /// What is this computer's own beside its disk is kept here: who it is, its firmware's
    /// variables and what its console says.
    pub folder: PathBuf,
    /// The screen at first, in points of the Mac's.
    pub screen: (u32, u32),
    /// Every pixel of the Mac's screen. Drawing them all is slow without 3D.
    pub is_sharp: bool,
    /// Whether its window is there from the start.
    pub is_shown: bool,
}

/// What the system inside finds as `/dev/virtio-ports/NAME`. What it writes there comes out of
/// the other end of `stream`, and the other way around.
#[derive(Clone, Debug)]
pub struct Port {
    pub name: String,
    pub stream: Arc<UnixStream>,
}

/// What became of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The machine runs: its firmware begins.
    Started,
    Shown,
    /// Its window was closed. It goes on.
    Hidden,
    /// Its power button was pressed.
    Leaving,
    /// It was asked to end, and does not within [`GRACE`]. It goes on.
    StaysOn,
    /// It has ended, or never began.
    Ended(std::result::Result<(), String>),
}

/// Tells a computer that runs in this process what to do.
#[derive(Clone, Copy, Debug)]
pub struct Remote;

impl Remote {
    /// Opens its window, or brings it to the front.
    pub fn show(self) {
        self.tell(Screen::show);
    }

    /// Closes its window. It goes on.
    pub fn hide(self) {
        self.tell(Screen::hide);
    }

    /// Presses the power button: the system inside ends by itself.
    pub fn turn_off(self) {
        self.tell(Screen::turn_off);
    }

    /// Pulls the plug. What was not written yet is lost.
    pub fn cut(self) {
        self.tell(Screen::cut);
    }

    fn tell(self, what: fn(&Screen)) {
        DispatchQueue::main().exec_async(move || {
            RUNNING.with_borrow(|running| {
                if let Some(screen) = running {
                    what(screen);
                }
            });
        });
    }
}

thread_local! {
    /// The one of this process. Only the main thread has it.
    static RUNNING: RefCell<Option<Retained<Screen>>> = const { RefCell::new(None) };
}

struct State {
    vm: Retained<VZVirtualMachine>,
    window: Retained<NSWindow>,
    is_sharp: bool,
    on: Box<dyn Fn(Event)>,
    /// macOS waits for it to end, at the end of the session.
    is_leaving: Cell<bool>,
    /// How often it was asked to end: an older question is no longer of interest.
    asked: Cell<u32>,
}

define_class!(
    // SAFETY: NSObject has no rules for those made from it, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "HideCoreComputer"]
    #[ivars = State]
    struct Screen;

    unsafe impl NSObjectProtocol for Screen {}

    unsafe impl NSApplicationDelegate for Screen {
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            self.ivars().is_leaving.set(true);
            self.turn_off();
            NSApplicationTerminateReply::TerminateLater
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _: &NSApplication, _: bool) -> bool {
            self.show();
            false
        }
    }

    unsafe impl NSWindowDelegate for Screen {
        /// The window goes and the machine stays on.
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _: &NSWindow) -> bool {
            self.hide();
            false
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn did_resize(&self, _: &NSNotification) {
            self.fit();
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn is_full(&self, _: &NSNotification) {
            self.fit();
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn is_not_full(&self, _: &NSNotification) {
            self.fit();
        }
    }

    unsafe impl VZVirtualMachineDelegate for Screen {
        #[unsafe(method(guestDidStopVirtualMachine:))]
        fn stopped(&self, _: &VZVirtualMachine) {
            self.end(Ok(()));
        }

        #[unsafe(method(virtualMachine:didStopWithError:))]
        fn failed(&self, _: &VZVirtualMachine, error: &NSError) {
            self.end(Err(error.localizedDescription().to_string()));
        }
    }

    impl Screen {
        #[unsafe(method(pressPower:))]
        fn press_power(&self, _: Option<&NSObject>) {
            self.turn_off();
        }
    }
);

impl Screen {
    fn new(state: State, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(state);
        // SAFETY: NSObject's own `init`.
        unsafe { msg_send![super(this), init] }
    }

    fn say(&self, event: Event) {
        (self.ivars().on)(event);
    }

    fn show(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        let window = &self.ivars().window;
        let was_shown = window.isVisible();
        window.makeKeyAndOrderFront(None);
        #[expect(deprecated, reason = "what takes its place needs macOS 14")]
        app.activateIgnoringOtherApps(true);
        if !was_shown {
            self.say(Event::Shown);
        }
    }

    fn hide(&self) {
        self.ivars().window.orderOut(None);
        // Nothing of it is on the screen, so nothing of it is in the Dock.
        let app = NSApplication::sharedApplication(self.mtm());
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        self.say(Event::Hidden);
    }

    /// Gives the machine a screen of the window's size. Before macOS 14 the picture is only
    /// made larger or smaller.
    fn fit(&self) {
        if !available!(macos = 14.0) {
            return;
        }
        let state = self.ivars();
        let Some(view) = state.window.contentView() else {
            return;
        };
        let mut size = view.bounds().size;
        if state.is_sharp {
            size = view.convertSizeToBacking(size);
        }
        let _ = guarded(|| unsafe {
            let screens = state.vm.graphicsDevices();
            let screen = screens
                .firstObject()
                .and_then(|one| one.displays().firstObject());
            if let Some(screen) = screen {
                let size = CGSize::new(size.width.round(), size.height.round());
                // A system that does not listen keeps its size, and the view fits it in.
                let _ = screen.reconfigureWithSizeInPixels_error(size);
            }
        });
    }

    fn turn_off(&self) {
        let state = self.ivars();
        let asked = state.asked.get().wrapping_add(1);
        state.asked.set(asked);
        let pressed = guarded(|| unsafe { state.vm.requestStopWithError() }.is_ok());
        if !pressed.unwrap_or(false) && state.is_leaving.get() {
            // Still in its firmware, or no longer there.
            return self.cut();
        }
        self.say(Event::Leaving);
        let when = DispatchTime::try_from(GRACE).expect("not that long");
        let _ = DispatchQueue::main().after(when, move || {
            RUNNING.with_borrow(|running| {
                let Some(screen) = running else { return };
                let state = screen.ivars();
                if state.asked.get() != asked {
                    return;
                }
                if state.is_leaving.get() {
                    screen.cut();
                } else {
                    screen.say(Event::StaysOn);
                }
            });
        });
    }

    fn cut(&self) {
        let done = RcBlock::new(|error: *mut NSError| {
            let error = (!error.is_null()).then(|| describe(error));
            RUNNING.with_borrow(|running| {
                if let Some(screen) = running {
                    screen.end(error.map_or(Ok(()), Err));
                }
            });
        });
        let vm = &self.ivars().vm;
        if let Err(error) = guarded(|| unsafe { vm.stopWithCompletionHandler(&done) }) {
            self.end(Err(error));
        }
    }

    /// The machine is no more, and so neither is this process.
    fn end(&self, how: std::result::Result<(), String>) {
        let code = i32::from(how.is_err());
        self.say(Event::Ended(how));
        if self.ivars().is_leaving.get() {
            NSApplication::sharedApplication(self.mtm()).replyToApplicationShouldTerminate(true);
        }
        std::process::exit(code);
    }

    fn start(&self) {
        let vm = &self.ivars().vm;
        let done = RcBlock::new(|error: *mut NSError| {
            let error = (!error.is_null()).then(|| describe(error));
            RUNNING.with_borrow(|running| {
                let Some(screen) = running else { return };
                match error {
                    None => screen.say(Event::Started),
                    Some(error) => screen.end(Err(error)),
                }
            });
        });
        if let Err(error) = guarded(|| unsafe { vm.startWithCompletionHandler(&done) }) {
            self.end(Err(error));
        }
    }
}

/// Starts the computer and stays until it has ended, which ends the process: with 0 after a
/// power-off, and with 1 if it failed. `on` hears of all that happens, on the main thread.
///
/// It must be called on the main thread. It only returns if the computer cannot be made.
pub fn run(computer: &Computer, on: impl Fn(Event) + 'static) -> Result<()> {
    let main = MainThreadMarker::new().ok_or("a computer's window needs the main thread")?;
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let config = guarded(|| configuration(computer))??;
    // SAFETY: a configuration that was found valid. The machine is of the main queue, and
    // this is the main thread.
    let vm = guarded(|| unsafe {
        VZVirtualMachine::initWithConfiguration(VZVirtualMachine::alloc(), &config)
    })?;
    let window = window(computer, &vm, main)?;
    let screen = Screen::new(
        State {
            vm: vm.clone(),
            window: window.clone(),
            is_sharp: computer.is_sharp,
            on: Box::new(on),
            is_leaving: Cell::new(false),
            asked: Cell::new(0),
        },
        main,
    );
    app.setMainMenu(Some(&menu(&computer.name, &screen, main)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*screen)));
    window.setDelegate(Some(ProtocolObject::from_ref(&*screen)));
    // SAFETY: the delegate lives as long as the process, in `RUNNING`.
    unsafe { vm.setDelegate(Some(ProtocolObject::from_ref(&*screen))) };
    RUNNING.set(Some(screen.clone()));
    if computer.is_shown {
        screen.show();
    }
    screen.start();
    app.run();
    Ok(())
}

fn window(
    computer: &Computer,
    vm: &VZVirtualMachine,
    main: MainThreadMarker,
) -> Result<Retained<NSWindow>> {
    let (width, height) = computer.screen;
    let place = NSRect::new(
        NSPoint::new(0., 0.),
        NSSize::new(width.into(), height.into()),
    );
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    // SAFETY: a window that is not released when it closes: `Retained` holds it.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            place,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    let view = guarded(|| unsafe {
        let view = VZVirtualMachineView::initWithFrame(VZVirtualMachineView::alloc(main), place);
        view.setVirtualMachine(Some(vm));
        view
    })?;
    window.setTitle(&NSString::from_str(&computer.name));
    window.setContentView(Some(&view));
    window.makeFirstResponder(Some(&view));
    window.setContentMinSize(NSSize::new(640., 400.));
    window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
    window.center();
    // Where it was the last time, one place for each name.
    window.setFrameAutosaveName(&NSString::from_str(&format!("computer {}", computer.name)));
    Ok(window)
}

fn menu(name: &str, screen: &Screen, main: MainThreadMarker) -> Retained<NSMenu> {
    let item = |menu: &NSMenu, title: &str, action, key: &str| {
        // SAFETY: each action is one of AppKit's own, or `pressPower:` of `screen`.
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
        let menu = NSMenu::initWithTitle(NSMenu::alloc(main), &NSString::from_str(title));
        let head = NSMenuItem::new(main);
        head.setSubmenu(Some(&menu));
        bar.addItem(&head);
        menu
    };
    let own = add(name);
    item(&own, &format!("Hide {name}"), sel!(hide:), "h");
    item(&own, "Hide Others", sel!(hideOtherApplications:), "");
    own.addItem(&NSMenuItem::separatorItem(main));
    let off = item(&own, &format!("Turn Off {name}"), sel!(pressPower:), "");
    // SAFETY: `screen` lives as long as the process.
    unsafe { off.setTarget(Some(screen)) };
    let window = add("Window");
    item(&window, "Close, and Leave It On", sel!(performClose:), "w");
    item(&window, "Minimize", sel!(performMiniaturize:), "m");
    item(&window, "Full Screen", sel!(toggleFullScreen:), "");
    bar
}

/// The bytes of a file, made by `new` if there is none.
fn kept(path: &Path, new: impl FnOnce() -> Vec<u8>) -> std::io::Result<Vec<u8>> {
    match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let bytes = new();
            std::fs::write(path, &bytes)?;
            Ok(bytes)
        }
        read => read,
    }
}

fn configuration(computer: &Computer) -> Result<Retained<VZVirtualMachineConfiguration>> {
    let file = |name: &str| computer.folder.join(name);
    let failed =
        |what: &Path, error: &dyn std::fmt::Display| format!("{}: {error}", what.display());
    // SAFETY: objects made here, of the types that the framework asks for.
    unsafe {
        let config = VZVirtualMachineConfiguration::new();
        config.setCPUCount(computer.cpus);
        config.setMemorySize(computer.memory);

        let platform = VZGenericPlatformConfiguration::new();
        let id = file("identifier");
        let bytes = kept(&id, || {
            VZGenericMachineIdentifier::new()
                .dataRepresentation()
                .to_vec()
        })
        .map_err(|error| failed(&id, &error))?;
        let known = VZGenericMachineIdentifier::initWithDataRepresentation(
            VZGenericMachineIdentifier::alloc(),
            &NSData::with_bytes(&bytes),
        )
        .ok_or_else(|| failed(&id, &"it is damaged"))?;
        platform.setMachineIdentifier(&known);
        config.setPlatform(&platform);

        let store = file("firmware");
        let variables = if store.exists() {
            VZEFIVariableStore::initWithURL(VZEFIVariableStore::alloc(), &url(&store))
        } else {
            VZEFIVariableStore::initCreatingVariableStoreAtURL_options_error(
                VZEFIVariableStore::alloc(),
                &url(&store),
                VZEFIVariableStoreInitializationOptions::empty(),
            )
            .map_err(|error| failed(&store, &error.localizedDescription()))?
        };
        let loader = VZEFIBootLoader::new();
        loader.setVariableStore(Some(&variables));
        config.setBootLoader(Some(&loader));

        let disks: Vec<_> = computer.disks.iter().map(drive).collect::<Result<_>>()?;
        config.setStorageDevices(&NSArray::from_retained_slice(&disks));
        let shares: Vec<_> = computer.shares.iter().map(shared).collect();
        config.setDirectorySharingDevices(&NSArray::from_retained_slice(&shares));

        let network = VZVirtioNetworkDeviceConfiguration::new();
        network.setAttachment(Some(&VZNATNetworkDeviceAttachment::new()));
        config.setNetworkDevices(&NSArray::from_retained_slice(&[network.into_super()]));

        let (width, height) = computer.screen;
        let times = if computer.is_sharp { 2 } else { 1 };
        let graphics = VZVirtioGraphicsDeviceConfiguration::new();
        let screen = VZVirtioGraphicsScanoutConfiguration::initWithWidthInPixels_heightInPixels(
            VZVirtioGraphicsScanoutConfiguration::alloc(),
            (width * times) as isize,
            (height * times) as isize,
        );
        graphics.setScanouts(&NSArray::from_retained_slice(&[screen]));
        config.setGraphicsDevices(&NSArray::from_retained_slice(&[graphics.into_super()]));
        config.setKeyboards(&NSArray::from_retained_slice(&[
            VZUSBKeyboardConfiguration::new().into_super(),
        ]));
        config.setPointingDevices(&NSArray::from_retained_slice(&[
            VZUSBScreenCoordinatePointingDeviceConfiguration::new().into_super(),
        ]));

        // It is heard. It hears nothing: the Mac's microphone is not given to it.
        let plays = VZVirtioSoundDeviceOutputStreamConfiguration::new();
        plays.setSink(Some(&VZHostAudioOutputStreamSink::new()));
        let sound = VZVirtioSoundDeviceConfiguration::new();
        sound.setStreams(&NSArray::from_retained_slice(&[plays.into_super()]));
        config.setAudioDevices(&NSArray::from_retained_slice(&[sound.into_super()]));

        let console = file("console.log");
        std::fs::write(&console, b"").map_err(|error| failed(&console, &error))?;
        let log = VZFileSerialPortAttachment::initWithURL_append_error(
            VZFileSerialPortAttachment::alloc(),
            &url(&console),
            true,
        )
        .map_err(|error| failed(&console, &error.localizedDescription()))?;
        let port = VZVirtioConsoleDeviceSerialPortConfiguration::new();
        port.setAttachment(Some(&log));
        config.setSerialPorts(&NSArray::from_retained_slice(&[port.into_super()]));

        // For the clipboard, once the system inside has an agent for it.
        let agent = VZVirtioConsolePortConfiguration::new();
        agent.setName(Some(&VZSpiceAgentPortAttachment::spiceAgentPortName()));
        agent.setAttachment(Some(&VZSpiceAgentPortAttachment::new()));
        let channels = VZVirtioConsoleDeviceConfiguration::new();
        channels
            .ports()
            .setObject_atIndexedSubscript(Some(&agent), 0);
        for (index, port) in computer.ports.iter().enumerate() {
            let ours = port.stream.try_clone();
            let ours = ours.map_err(|error| format!("the port {}: {error}", port.name))?;
            // It closes the descriptor, which is its own from here on.
            let file = NSFileHandle::initWithFileDescriptor_closeOnDealloc(
                NSFileHandle::alloc(),
                ours.into_raw_fd(),
                true,
            );
            let attachment =
                VZFileHandleSerialPortAttachment::initWithFileHandleForReading_fileHandleForWriting(
                    VZFileHandleSerialPortAttachment::alloc(),
                    Some(&file),
                    Some(&file),
                );
            let one = VZVirtioConsolePortConfiguration::new();
            one.setName(Some(&NSString::from_str(&port.name)));
            one.setAttachment(Some(&attachment));
            channels
                .ports()
                .setObject_atIndexedSubscript(Some(&one), index + 1);
        }
        config.setConsoleDevices(&NSArray::from_retained_slice(&[channels.into_super()]));

        config.setEntropyDevices(&NSArray::from_retained_slice(&[
            VZVirtioEntropyDeviceConfiguration::new().into_super(),
        ]));
        config.setMemoryBalloonDevices(&NSArray::from_retained_slice(&[
            VZVirtioTraditionalMemoryBalloonDeviceConfiguration::new().into_super(),
        ]));

        config.validateWithError().map_err(|error| {
            format!(
                "this computer cannot be made: {}",
                error.localizedDescription()
            )
        })?;
        Ok(config)
    }
}
