//! The main window: a sidebar with the sections, the section's own view, and
//! an open item beside it. Each has its part of the row at the top, which is
//! the window's title bar too.

mod computers;
#[cfg(feature = "pictures")]
mod pictures;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Action, AnyView, App, Bounds, ClickEvent, Context, Div, Entity, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, MouseMoveEvent, PlatformInput, Render, Role, ScrollHandle,
    SharedString, Subscription, Task, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowOptions, div, point, prelude::*, px, size,
};
use hidecore_core::room::RoomLeft;

use self::computers::{Docker, Elsewhere};
use crate::activity::Activity;
use crate::builds::Builds;
use crate::containers::Containers;
use crate::devices::Devices;
use crate::engine;
use crate::engines::Engines;
use crate::icons::{Icon, icon};
use crate::images::Images;
use crate::layout::{Layout, Split, Splits};
use crate::list::{Kind, Line, List, ListEvent, Page};
use crate::machines::Machines;
#[cfg(not(target_os = "macos"))]
use crate::menu_bar::Early;
use crate::menu_bar::{self, MenuBar};
use crate::networks::Networks;
use crate::notifications::{About, Notifier};
use crate::pane;
use crate::placement::Placement;
use crate::pods::Pods;
use crate::projects::Projects;
use crate::quit;
use crate::remembered::Remembered;
use crate::scroll_bar;
use crate::services::Services;
use crate::settings::{Part, Settings, SettingsEvent};
use crate::shown;
use crate::sidebar::Sidebar;
use crate::store::{Store, WorkNews};
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::updates::Updates;
use crate::volumes::Volumes;
use crate::welcome::{Welcome, WelcomeEvent};
use crate::widgets::{Tone, button, caption, icon_button, pressable, strip};
use crate::{
    CheckForUpdates, CloseWindow, FocusNext, FocusPrevious, OpenSettings, Search, ShowSection,
    ShowWelcome, ToggleSidebar, chrome,
};

const TITLE: &str = "hideCore";
/// The window's, when the app opens for the first time.
const SIZE: (f32, f32) = (1080., 700.);
/// How long the window has to stay somewhere for that to be written down.
const SETTLED: Duration = Duration::from_millis(400);

/// What the sidebar offers. A section is added here once it works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Projects,
    Containers,
    Images,
    Volumes,
    Networks,
    Builds,
    Pods,
    Services,
    Machines,
    Devices,
    Activity,
    Settings,
}

impl Section {
    /// Those that are only there while Kubernetes is on.
    const OF_THE_CLUSTER: [Self; 2] = [Self::Pods, Self::Services];

    /// Those that are only there while something is turned on.
    const SOMETIMES: [Self; 3] = [Self::Pods, Self::Services, Self::Devices];

    /// The sidebar's groups, in order.
    const GROUPS: [(&str, &[Self]); 4] = [
        (
            "Docker",
            &[
                Self::Projects,
                Self::Containers,
                Self::Images,
                Self::Volumes,
                Self::Networks,
                Self::Builds,
            ],
        ),
        ("Kubernetes", &Self::OF_THE_CLUSTER),
        ("Linux", &[Self::Machines, Self::Devices]),
        ("General", &[Self::Activity, Self::Settings]),
    ];

    /// The sidebar's, with their numbers. The settings have a shortcut of their own, as
    /// everywhere. Those that are not always there come last: no other changes its number.
    pub fn numbered() -> impl Iterator<Item = (usize, Self)> {
        let sections = Self::GROUPS.iter().flat_map(|(_, sections)| *sections);
        sections
            .copied()
            .filter(|section| *section != Self::Settings && !Self::SOMETIMES.contains(section))
            .chain(Self::SOMETIMES)
            .enumerate()
    }

    pub fn is_of_the_cluster(self) -> bool {
        Self::OF_THE_CLUSTER.contains(&self)
    }

    /// Whether it is about Docker, and so is there for every computer's.
    fn is_docker(self) -> bool {
        self == Self::Activity || Self::GROUPS[0].1.contains(&self)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Containers => "Containers",
            Self::Images => "Images",
            Self::Volumes => "Volumes",
            Self::Networks => "Networks",
            Self::Builds => "Builds",
            Self::Pods => "Pods",
            Self::Services => "Services",
            Self::Machines => "Machines",
            Self::Devices => "Serial Ports",
            Self::Activity => "Activity",
            Self::Settings => "Settings",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Projects => Icon::Projects,
            Self::Containers => Icon::Container,
            Self::Images => Icon::Images,
            Self::Volumes => Icon::Volume,
            Self::Networks => Icon::Network,
            Self::Builds => Icon::Build,
            Self::Pods => Icon::Pod,
            Self::Services => Icon::Service,
            Self::Machines => Icon::Machine,
            Self::Devices => Icon::Device,
            Self::Activity => Icon::Activity,
            Self::Settings => Icon::Settings,
        }
    }

    fn search_hint(self) -> &'static str {
        match self {
            Self::Projects => "Search projects",
            Self::Containers => "Search containers",
            Self::Images => "Search images",
            Self::Volumes => "Search volumes",
            Self::Networks => "Search networks",
            Self::Builds => "Search builds",
            Self::Pods => "Search pods",
            Self::Services => "Search services",
            Self::Machines => "Search machines",
            Self::Devices => "Search serial ports",
            Self::Activity => "Search activity",
            Self::Settings => crate::settings::SEARCH_HINT,
        }
    }
}

/// What is turned on of that which has sections of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sometimes {
    cluster: bool,
    devices: bool,
}

impl Sometimes {
    /// Whether a section can be turned to now.
    pub fn has(self, section: Section) -> bool {
        match section {
            Section::Pods | Section::Services => self.cluster,
            Section::Devices => self.devices,
            _ => true,
        }
    }
}

pub struct MainWindow {
    section: Section,
    sidebar: Sidebar,
    layout: Layout,
    /// The sidebar's button keeps the keyboard when it moves with it.
    sidebar_button: FocusHandle,
    sections: ScrollHandle,
    /// Has the sidebar scroll to the selected section, once.
    show_section: Rc<Cell<bool>>,
    focus_handle: FocusHandle,
    search: Entity<TextField>,
    /// The Docker of this computer.
    here: Docker,
    elsewhere: Option<Elsewhere>,
    /// Other computers that the user turned away from before all was done or read.
    left: Vec<Elsewhere>,
    engines: Entity<Engines>,
    machines: Entity<List<Machines>>,
    pods: Entity<List<Pods>>,
    services: Entity<List<Services>>,
    devices: Entity<List<Devices>>,
    /// Which of the pages are there that are not always.
    there: Sometimes,
    /// Whether the user can see the window.
    is_seen: bool,
    activity: Entity<Activity>,
    settings: Entity<Settings>,
    updates: Entity<Updates>,
    welcome: Entity<Welcome>,
    /// Whether the welcome is over everything else.
    welcoming: bool,
    /// In a window that took another's place: GPUI has the pointer where it was in
    /// that one, on what closed it, until it moves over this one.
    pointer_is_old: bool,
    /// Where the window went, until that is written down.
    moved: Option<Placement>,
    settling: Option<Task<()>>,
    menu_bar: Entity<MenuBar>,
    _notifier: Entity<Notifier>,
    /// What the user has read of the room on this computer's disk.
    read_room: RoomLeft,
    _subscriptions: Vec<Subscription>,
}

/// Brings the main window forward for what another one was asked and cannot do.
pub fn hand_over(action: &impl Action, cx: &mut App) {
    let action = action.boxed_clone();
    menu_bar::show_window(cx);
    shown::in_window(cx, move |window, cx| {
        window.activate_window();
        window.dispatch_action(action, cx);
    });
}

/// What the main window shows, if it is in front.
pub fn in_front(cx: &mut App) -> Option<Section> {
    let window = shown::window(cx)?.downcast::<MainWindow>()?;
    let section = window.update(cx, |main, window, _| {
        window.is_window_active().then_some(main.section)
    });
    section.ok()?
}

/// Has the main window show what a notification was about.
pub fn show_what(about: About, cx: &mut App) {
    shown::in_window(cx, move |window, cx| {
        if let Some(Some(main)) = window.root::<MainWindow>() {
            main.update(cx, |main, cx| main.show_what(about, window, cx));
        }
    });
}

/// Opens the app's window, where it was the last time. `main` is what one showed
/// before it. `show` is false where the app opens only for its item in the menu bar or
/// the tray.
pub fn open(main: Option<Entity<MainWindow>>, show: bool, cx: &mut App) {
    #[cfg(windows)]
    menu_bar::wake(cx);
    let place = Remembered::get(cx).window.as_ref();
    let (bounds, display_id) = place
        .and_then(|place| place.to_window(cx))
        .unwrap_or_else(|| {
            let size = size(px(SIZE.0), px(SIZE.1));
            let bounds = Bounds::centered(None, size, cx);
            (WindowBounds::Windowed(bounds), None)
        });
    cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            display_id,
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(
                    px(chrome::TRAFFIC_LIGHTS.0),
                    px(chrome::TRAFFIC_LIGHTS.1),
                )),
            }),
            // Or macOS holds back the first click on what is in the bar.
            app_owns_titlebar_drag: true,
            show,
            focus: show,
            window_decorations: Some(WindowDecorations::Client),
            window_min_size: Some(size(px(760.), px(480.))),
            app_id: Some(crate::APP_ID.into()),
            icon: crate::window_icon(),
            ..Default::default()
        },
        |window, cx| match main {
            Some(main) => {
                main.update(cx, |main, cx| {
                    main.pointer_is_old = true;
                    main.show_in(window, cx);
                });
                main
            }
            None => cx.new(|cx| MainWindow::new(window, cx)),
        },
    )
    .detach_and_log_err(cx);
}

impl Splits for MainWindow {
    fn layout(&mut self) -> &mut Layout {
        &mut self.layout
    }

    fn room(&self, window: &Window) -> f32 {
        let width = window.viewport_size().width.as_f32();
        let sidebar = if self.sidebar.shows() && !self.sidebar.floats() {
            self.layout.sidebar_in(width) + 1.
        } else {
            0.
        };
        width - chrome::SURROUNDINGS - sidebar
    }
}

impl MainWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let section = Section::Projects;
        let focus_handle = cx.focus_handle();
        let sidebar = Sidebar::remembered(cx);
        // What came at login goes on in the window.
        #[cfg(not(target_os = "macos"))]
        let Early {
            store,
            menu_bar,
            updates,
            notifier,
        } = Early::take(cx);
        #[cfg(target_os = "macos")]
        let store = cx.new(Store::new);
        #[cfg(target_os = "macos")]
        let menu_bar = cx.new(|cx| MenuBar::new(store.clone(), cx));
        #[cfg(target_os = "macos")]
        let updates = cx.new(|cx| Updates::new(store.clone(), cx));
        #[cfg(target_os = "macos")]
        let notifier = cx.new(|cx| Notifier::new(store.clone(), updates.clone(), cx));
        let search =
            cx.new(|cx| TextField::new("", section.search_hint(), window, cx).into_search());
        let here = Docker::new(store.clone(), cx);
        let engines = cx.new(Engines::new);
        let machines = cx.new(|cx| List::new(store.clone(), cx));
        let pods = cx.new(|cx| List::new(store.clone(), cx));
        let services = cx.new(|cx| List::new(store.clone(), cx));
        let devices = cx.new(|cx| List::new(store.clone(), cx));
        let activity = cx.new(|cx| Activity::new(store.clone(), window, cx));
        let welcome = cx.new(|cx| Welcome::new(store.clone(), cx));
        let settings =
            cx.new(|cx| Settings::new(&store, engines.clone(), updates.clone(), window, cx));
        menu_bar.update(cx, |_, cx| MenuBar::follow(&settings, cx));
        let of_lists = [
            Self::follow(&machines, cx),
            Self::follow(&pods, cx),
            Self::follow(&services, cx),
            Self::follow(&devices, cx),
        ];
        let mut this = Self {
            section,
            sidebar,
            layout: Layout::remembered(cx),
            sidebar_button: cx.focus_handle(),
            sections: ScrollHandle::new(),
            show_section: Rc::new(Cell::new(true)),
            focus_handle,
            _subscriptions: vec![
                shown::each(window, cx, |window, cx| {
                    cx.observe_window_appearance(window, Self::appearance_changed)
                }),
                shown::each(window, cx, |window, cx| {
                    cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                        this.moved(window, cx);
                        if this.pointer_is_old {
                            // It asks for the pointer again with every size.
                            let nowhere = MouseMoveEvent {
                                position: point(px(-1.), px(-1.)),
                                ..MouseMoveEvent::default()
                            };
                            window.dispatch_event(PlatformInput::MouseMove(nowhere), cx);
                        }
                        if this.sidebar.fit(window.viewport_size().width.as_f32()) {
                            this.sidebar_changed(cx);
                        }
                    })
                }),
                // What had the keyboard is gone, such as a pressed button: without
                // this no shortcut would work until the next click.
                shown::each(window, cx, |window, cx| {
                    cx.on_focus_lost(window, |this: &mut Self, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        // GPUI tells of a loss by comparing two frames: without
                        // one that has the focus back, it misses the next loss.
                        cx.defer_in(window, |_, window, _| window.refresh());
                    })
                }),
                shown::subscribe(&search, cx, Self::search_changed),
                shown::subscribe(&activity, cx, Self::show_in_place),
                shown::subscribe(&welcome, cx, |this, _, event, window, cx| {
                    this.welcome(*event == WelcomeEvent::Show, window, cx);
                }),
                cx.subscribe(&settings, |this, _, event, cx| {
                    let SettingsEvent::SearchFor(hint) = *event;
                    this.search.update(cx, |search, cx| {
                        search.clear(cx);
                        search.set_placeholder(hint);
                    });
                }),
                cx.on_app_quit(|this, cx| {
                    this.keep_place(cx);
                    Remembered::saved(cx)
                }),
                cx.observe(&here.store, |this, store, cx| {
                    // Said again when it happens again.
                    if store.read(cx).snapshot().room == RoomLeft::Enough {
                        this.read_room = RoomLeft::Enough;
                    }
                    this.sections_changed(cx);
                    cx.notify();
                }),
                // Its line shows how giving space back goes.
                cx.observe(&settings, |_, _, cx| cx.notify()),
                // Its line shows how a copy goes while it is closed.
                cx.observe(&welcome, |_, _, cx| cx.notify()),
                cx.observe(&engines, |this, engines, cx| {
                    this.engines_changed(&engines, cx);
                }),
                shown::each(window, cx, |window, cx| {
                    cx.observe_window_visibility(window, |this: &mut Self, visibility, _, cx| {
                        this.window_shows(visibility.is_visible(), cx);
                    })
                }),
                // This computer may have slept, or its contexts have changed.
                shown::each(window, cx, |window, cx| {
                    cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                        if window.is_window_active() {
                            this.window_shows(true, cx);
                            this.engines.update(cx, Engines::read_if_used);
                        }
                    })
                }),
            ],
            search,
            here,
            elsewhere: None,
            left: Vec::new(),
            engines,
            machines,
            pods,
            services,
            there: Sometimes::default(),
            devices,
            is_seen: false,
            activity,
            settings,
            updates,
            welcome,
            welcoming: false,
            pointer_is_old: false,
            moved: None,
            settling: None,
            menu_bar,
            _notifier: notifier,
            read_room: RoomLeft::Enough,
        };
        this._subscriptions.extend(of_lists.into_iter().flatten());
        // Where the user was the last time.
        let last = Remembered::get(cx).section.as_deref();
        let last = Section::numbered()
            .find(|(_, section)| Some(section.title()) == last && this.is_there(*section));
        this.select(last.map_or(section, |(_, section)| section), cx);
        this.show_in(window, cx);
        #[cfg(feature = "pictures")]
        pictures::take(window, cx);
        if !Remembered::get(cx).welcomed {
            Remembered::change(cx, |remembered| remembered.welcomed = true);
            this.welcome(true, window, cx);
        }
        this
    }

    /// Hears what a list asks for, and shows how what it makes goes.
    fn follow<K: Kind>(list: &Entity<List<K>>, cx: &mut Context<Self>) -> [Subscription; 2] {
        [
            shown::subscribe(list, cx, Self::show_in_place),
            cx.observe(list, |this, _, cx| {
                this.let_go(cx);
                cx.notify();
            }),
        ]
    }

    /// The list of a section that is one, of the computer that shows.
    fn list(&self, section: Section) -> Option<&dyn Page> {
        self.list_of(self.docker(), section)
    }

    fn list_of<'a>(&'a self, docker: &'a Docker, section: Section) -> Option<&'a dyn Page> {
        match section {
            Section::Machines => Some(&self.machines),
            Section::Devices => Some(&self.devices),
            Section::Pods => Some(&self.pods),
            Section::Services => Some(&self.services),
            _ => docker.page(section),
        }
    }

    /// The list that shows goes out of sight, without what was searched for in it.
    fn leave_list(&self, cx: &mut Context<Self>) {
        if let Some(list) = self.list(self.section) {
            list.set_on_screen(false, cx);
            list.set_filter("", cx);
        }
    }

    /// Makes `window` its own: the first, and each that comes after it on Linux and Windows.
    fn show_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        shown::set(window, cx);
        cx.set_global(Colors::chosen(window, cx));
        window.set_window_title(self.section.title());
        self.sidebar.fit(window.viewport_size().width.as_f32());
        crate::set_menus(self.sidebar.shows(), self.there, cx);
        window.focus(&self.focus_handle, cx);
        let visible = window.visibility().is_visible();
        self.activity
            .update(cx, |activity, cx| activity.set_window_shows(visible, cx));
        self.window_shows(visible, cx);
        // On macOS it is never removed, which AppKit does not survive on a Mac
        // with a Touch Bar (hideTerm's `close_window`).
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            if this.update(cx, |this, cx| this.close(cx)).is_err() {
                cx.quit();
            }
            false
        });
        cx.notify();
    }

    /// Notes where the window is, and writes it down once it has stayed there a moment.
    fn moved(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.moved = Some(Placement::of(window, cx));
        self.settling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLED).await;
            let _ = this.update(cx, |this, cx| this.keep_place(cx));
        }));
    }

    /// Writes down where the window went, if it did.
    pub fn keep_place(&mut self, cx: &mut Context<Self>) {
        if let Some(place) = self.moved.take()
            && Remembered::get(cx).window.as_ref() != Some(&place)
        {
            Remembered::change(cx, |remembered| remembered.window = Some(place));
        }
    }

    /// Closing the window quits, unless the app can be found in the menu bar or the
    /// tray.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.menu_bar.read(cx).shows() {
            self.window_shows(false, cx);
            #[cfg(not(target_os = "macos"))]
            self.activity
                .update(cx, |activity, cx| activity.set_window_shows(false, cx));
            menu_bar::put_away(cx);
            return;
        }
        quit::quit(cx);
    }

    /// Shows the welcome over everything else, or puts it away.
    fn welcome(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.welcoming = show;
        self.welcome
            .update(cx, |welcome, cx| welcome.set_open(show, cx));
        if !show {
            self.here.store.update(cx, Store::go_on);
        }
        // The next Tab begins at the first control.
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn appearance_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(Colors::chosen(window, cx));
        cx.refresh_windows();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar.toggle(cx);
        self.sidebar_changed(cx);
    }

    fn sidebar_changed(&mut self, cx: &mut Context<Self>) {
        self.show_section.set(true);
        crate::set_menus(self.sidebar.shows(), self.there, cx);
        cx.notify();
    }

    fn search_changed(
        &mut self,
        search: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Edited => {
                let filter = search.read(cx).text().to_owned();
                macro_rules! filter {
                    ($view:ident) => {
                        self.$view
                            .update(cx, |view, cx| view.set_filter(&filter, cx))
                    };
                }
                match (self.section, self.list(self.section)) {
                    (_, Some(list)) => list.set_filter(&filter, cx),
                    (Section::Activity, _) => filter!(activity),
                    (Section::Settings, _) => filter!(settings),
                    _ => {}
                }
            }
            TextFieldEvent::Cancelled => {
                search.update(cx, |search, cx| search.clear(cx));
                window.focus(&self.focus_handle, cx);
            }
            TextFieldEvent::Confirmed => {}
        }
    }

    /// Whether a section can be turned to now.
    fn is_there(&self, section: Section) -> bool {
        self.there.has(section)
    }

    /// Kubernetes may have been turned on or off, or devices for Linux.
    fn sections_changed(&mut self, cx: &mut Context<Self>) {
        let now = self.here.store.read(cx).snapshot();
        // Without a daemon nobody knows, and the pages say why.
        let has = match now.engine {
            Some(_) => Sometimes {
                cluster: now.kubernetes.wanted,
                devices: now.usb.wanted,
            },
            None => self.there,
        };
        if std::mem::replace(&mut self.there, has) == has {
            return;
        }
        crate::set_menus(self.sidebar.shows(), has, cx);
        if !self.is_there(self.section) {
            self.select(Section::Containers, cx);
        }
    }

    /// Kubernetes is asked what runs only while a page shows that.
    fn follow_cluster(&self, cx: &App) {
        let looks = self.is_seen && self.section.is_of_the_cluster();
        if let Some(live) = self.here.store.read(cx).live() {
            live.watch_cluster(looks);
        }
    }

    fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        // The others are about this computer.
        if !section.is_docker() && section != Section::Settings {
            self.choose_computer(None, cx);
        }
        // The search is about one section.
        self.search.update(cx, |search, cx| {
            search.clear(cx);
            search.set_placeholder(section.search_hint());
        });
        if section != self.section {
            self.leave_list(cx);
        }
        self.section = section;
        self.follow_cluster(cx);
        if let Some(list) = self.list(section) {
            list.set_on_screen(true, cx);
        }
        let title = section.title();
        if section != Section::Settings && Remembered::get(cx).section.as_deref() != Some(title) {
            Remembered::change(cx, |remembered| remembered.section = Some(title.into()));
        }
        shown::in_window(cx, move |window, _| window.set_window_title(title));
        self.show_section.set(true);
        if self.sidebar.floats() {
            self.sidebar.dismiss();
            self.sidebar_changed(cx);
        }
        // It measures only while it shows.
        let store = self.docker().store.clone();
        self.activity.update(cx, |activity, cx| {
            activity.set_store(&store, cx);
            activity.set_open(section == Section::Activity, cx);
        });
        if section == Section::Settings {
            self.settings.update(cx, |settings, cx| settings.opened(cx));
        }
        cx.notify();
    }

    /// Another section asked for a container or a machine.
    fn show_in_place<V: 'static>(
        &mut self,
        _: &Entity<V>,
        event: &ListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_to(event, window, cx);
    }

    fn show_what(&mut self, about: About, window: &mut Window, cx: &mut Context<Self>) {
        // All of it is about this computer.
        self.choose_computer(None, cx);
        match about {
            About::Container(id) => {
                let there = self.here.store.read(cx).snapshot().container(&id).is_some();
                if !there {
                    return self.select(Section::Containers, cx);
                }
                self.go_to(&ListEvent::Container(id.clone()), window, cx);
                let containers = self.here.containers.clone();
                containers.update(cx, |containers, cx| {
                    containers.look(&id, "Logs", window, cx);
                });
            }
            About::Containers => self.select(Section::Containers, cx),
            About::Disk => {
                self.select(Section::Settings, cx);
                self.settings
                    .update(cx, |settings, cx| settings.show_part(Part::Resources, cx));
            }
            // As any with a list, it says there how the engine is.
            About::Engine => self.select(Section::Projects, cx),
            About::Work(kind) => {
                let mut sections = Section::numbered().map(|(_, section)| section);
                let of_kind = sections.find(|one| one.title().eq_ignore_ascii_case(kind));
                if let Some(section) = of_kind.filter(|section| self.there.has(*section)) {
                    self.select(section, cx);
                }
            }
            // It has its line whatever the page.
            About::Update | About::Nothing => {}
        }
    }

    fn go_to(&mut self, event: &ListEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ListEvent::Container(id) => {
                let snapshot = self.docker().store.read(cx).snapshot();
                let container = snapshot.container(id);
                let pod = container.and_then(|one| snapshot.pod_of(one));
                let pod = pod.map(|pod| ListEvent::Pod(pod.id.to_owned()));
                if let Some(pod) = pod.filter(|_| self.there.cluster) {
                    return self.go_to(&pod, window, cx);
                }
                self.select(Section::Containers, cx);
                let containers = self.docker().containers.clone();
                containers.update(cx, |containers, cx| {
                    containers.select(id.clone(), window, cx)
                });
            }
            ListEvent::Pod(id) => {
                if self.there.cluster {
                    self.select(Section::Pods, cx);
                    self.pods
                        .update(cx, |pods, cx| pods.select(id.clone(), window, cx));
                }
            }
            ListEvent::Machine(name) => {
                self.select(Section::Machines, cx);
                self.machines
                    .update(cx, |machines, cx| machines.select(name.clone(), window, cx));
            }
            ListEvent::Image(id) => {
                self.select(Section::Images, cx);
                let images = self.docker().images.clone();
                images.update(cx, |images, cx| images.select(id.clone(), window, cx));
            }
            ListEvent::Run(image) => {
                self.select(Section::Containers, cx);
                let containers = self.docker().containers.clone();
                containers.update(cx, |containers, cx| {
                    let form = containers.make(window, cx);
                    form.update(cx, |form, cx| form.run_image(image, cx));
                });
            }
            ListEvent::Project(name) => {
                self.select(Section::Projects, cx);
                let projects = self.docker().projects.clone();
                projects.update(cx, |projects, cx| projects.select(name.clone(), window, cx));
            }
        }
    }

    /// What goes on in the lists, or went wrong, while its own place does not show it.
    fn render_away(&self, cx: &mut Context<Self>) -> Vec<impl IntoElement + use<>> {
        let colors = Colors::get(cx);
        let mut strips = Vec::new();
        let room = self.here.store.read(cx).snapshot().room;
        if let Some(text) = room.text()
            && room != self.read_room
        {
            let images = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.choose_computer(None, cx);
                this.select(Section::Images, cx);
            });
            let images = button("room-images", "Show Images", colors).on_click(images);
            let dismiss = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.read_room = RoomLeft::Little;
                cx.notify();
            });
            let dismiss = button("dismiss-room", "Dismiss", colors).on_click(dismiss);
            let mut actions = vec![dismiss.into_any_element(), images.into_any_element()];
            if room == RoomLeft::None {
                // No image can be deleted now, and it is so until there is room.
                actions.clear();
            }
            strips.push(strip(
                "room",
                text.to_owned(),
                Tone::Failed,
                actions,
                colors,
            ));
        }
        for (docker, computer) in self.all_dockers() {
            for (_, section) in Section::numbered() {
                // The machines are only here.
                if computer.is_some() && !section.is_docker() {
                    continue;
                }
                let Some(list) = self.list_of(docker, section) else {
                    continue;
                };
                for line in list.lines(cx) {
                    let mut actions = Vec::new();
                    if let Some(dismiss) = list.dismiss(&line) {
                        let dismiss = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            dismiss(cx);
                        };
                        let dismiss = button("dismiss-away", "Dismiss", colors).on_click(dismiss);
                        actions.push(dismiss.into_any_element());
                    }
                    let Line { text, tone, of } = line;
                    if let Some(there) = self.way_to(computer, cx) {
                        let show = cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.choose_computer(there.as_deref(), cx);
                            this.select(section, cx);
                            if let Some(list) = this.list(section) {
                                list.show(of.clone(), window, cx);
                            }
                        });
                        let show = button("show-away", "Show", colors).on_click(show);
                        actions.push(show.into_any_element());
                    }
                    strips.push(strip(("away", strips.len()), text, tone, actions, colors));
                }
            }
        }
        let settings = self.section == Section::Settings && !self.welcoming;
        if let Some((text, tone)) = self.settings.read(cx).away(settings, cx) {
            let show = cx.listener(|this, _: &ClickEvent, window, cx| {
                this.select(Section::Settings, cx);
                this.settings
                    .update(cx, |settings, cx| settings.show_away(window, cx));
            });
            let show = button("show-away", "Show", colors).on_click(show);
            let actions = vec![show.into_any_element()];
            strips.push(strip(("away", strips.len()), text, tone, actions, colors));
        }
        strips
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let width = window.viewport_size().width.as_f32();
        let width = self.layout.sidebar_in(width);
        let computers = self.render_computers(cx);
        let is_far = self.shown_elsewhere().is_some();
        let there = self.there;
        let is_there = move |section: &Section| {
            let here = !is_far || section.is_docker() || *section == Section::Settings;
            here && there.has(*section)
        };
        let groups = Section::GROUPS.into_iter();
        let groups = groups.filter(|(_, sections)| sections.iter().any(is_there));
        let groups = groups.map(|(title, sections)| {
            let rows: Vec<_> = sections
                .iter()
                .filter(|section| is_there(section))
                .map(|&section| self.sidebar_row(section, cx))
                .collect();
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(caption(title, colors).px_2p5().pb_1())
                .children(rows)
        });
        let groups = div()
            .flex()
            .flex_col()
            .gap_5()
            .px_2()
            .pt_2()
            .children(computers)
            .children(groups);
        chrome::Frame::of(window)
            .round(div(), true, false)
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(colors.sidebar)
            .when(self.sidebar.floats(), |sidebar| {
                sidebar.border_r_1().border_color(colors.border)
            })
            .child(
                chrome::bar("sidebar-bar", colors)
                    .border_color(gpui::transparent_black())
                    .child(self.render_sidebar_button(window, cx)),
            )
            .child(
                div()
                    .id("sections")
                    .role(Role::TabList)
                    .aria_label("Sections")
                    .flex_1()
                    .min_h_0()
                    .child(
                        scroll_bar::page("sections-page", "Sections", groups)
                            .with(&self.sections)
                            .without_keys(),
                    ),
            )
            .child(engine::footer(&self.docker().store, cx))
    }

    fn sidebar_row(&self, section: Section, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let selected = section == self.section;
        pressable(section.title(), section.title(), colors)
            .role(Role::Tab)
            .aria_selected(selected)
            .flex()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .h(px(32.))
            .rounded_md()
            .text_sm()
            .when(selected, |row| {
                row.relative()
                    .bg(colors.accent)
                    .text_color(colors.on_accent)
                    .child(scroll_bar::in_sight(&self.sections, &self.show_section))
            })
            .when(!selected, |row| row.hover(|row| row.bg(colors.hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.select(section, cx)))
            .child(icon(
                section.icon(),
                px(14.),
                if selected {
                    colors.on_accent
                } else {
                    colors.muted
                },
            ))
            .child(section.title())
    }

    /// The button that hides and shows the sidebar, after the system's own.
    fn render_sidebar_button(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let label = if self.sidebar.shows() {
            "Hide the sidebar"
        } else {
            "Show the sidebar"
        };
        let lights = chrome::traffic_lights_width(window);
        let left = if lights > 0. { lights } else { 10. };
        chrome::controls().ml(px(left)).child(
            icon_button("toggle-sidebar", Icon::Sidebar, label, colors)
                .track_focus(&self.sidebar_button)
                .rounded_full()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_sidebar(cx))),
        )
    }

    /// The part of the top row over the section: its title and the search.
    fn render_bar(
        &self,
        alone: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let title = SharedString::from(self.section.title());
        let captions = if alone {
            chrome::captions_width(window)
        } else {
            0.
        };
        let makes = self.list(self.section).and_then(|list| list.makes(cx));
        let store = self.docker().store.read(cx);
        let makes = makes.filter(|_| store.live().is_some());
        let far = self.shown_elsewhere().filter(|_| self.section.is_docker());
        let far = far.map(|name| pane::elsewhere(name, colors));
        let new = makes.map(|label| {
            let make = cx.listener(|this, _: &ClickEvent, window, cx| {
                if let Some(list) = this.list(this.section) {
                    list.make(window, cx);
                }
            });
            chrome::controls()
                .pl_2()
                .child(icon_button("new", Icon::Plus, label, colors).on_click(make))
        });
        let button = (!self.sidebar.shows()).then(|| self.render_sidebar_button(window, cx));
        let left = if button.is_some() { 10. } else { 16. };
        chrome::bar("section-bar", colors)
            .pr(px(12. + captions))
            .children(button)
            .child(
                div()
                    .id("title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(title.clone())
                    .flex_none()
                    .pl(px(left))
                    .pr_4()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(far)
            .child(
                div().pl_3().flex().flex_1().min_w_0().justify_end().child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(260.))
                        .occlude()
                        .child(self.search.clone()),
                ),
            )
            .children(new)
    }

    /// What the keys scroll from anywhere in the window: a page that is all there is.
    fn page(&self, cx: &App) -> Option<ScrollHandle> {
        if self.welcoming {
            return Some(self.welcome.read(cx).scroll().clone());
        }
        match self.section {
            Section::Settings => self.settings.read(cx).scroll(cx),
            _ => None,
        }
    }

    /// The section's view, and the item open in it.
    fn content(&self, cx: &App) -> (AnyView, Option<AnyView>) {
        if let Some(list) = self.list(self.section) {
            return list.views(cx);
        }
        match self.section {
            Section::Activity => (self.activity.clone().into(), None),
            _ => (self.settings.clone().into(), None),
        }
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let room = self.room(window);
        self.settings.update(cx, |settings, _| settings.room = room);
        let (section, pane) = self.content(cx);
        let this = cx.weak_entity();
        let close = move |_: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.close(cx));
        };
        let captions = chrome::has_captions(window).then(|| {
            let captions = chrome::Captions {
                text: colors.muted,
                hover: colors.hover,
            };
            div()
                .absolute()
                .top_0()
                .right_0()
                .h(px(chrome::BAR_HEIGHT))
                .child(chrome::caption_buttons(window, captions, close))
        });
        let views = div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_bar(pane.is_none(), window, cx))
                    .child(div().flex_1().min_h_0().child(section)),
            )
            .children(
                pane.is_some()
                    .then(|| self.layout.divider(Split::Pane, cx).into_any_element()),
            )
            .children(pane.map(|pane| {
                let width = self.layout.pane_in(self.room(window));
                div().flex_none().w(px(width)).h_full().child(pane)
            }));
        let copying = self.welcome.update(cx, |welcome, cx| welcome.line(cx));
        let away = self.render_away(cx);
        let beside = self.sidebar.shows() && !self.sidebar.floats();
        let content = div()
            .size_full()
            .relative()
            .flex()
            .bg(colors.window)
            .text_color(colors.text)
            .font_family(".SystemUIFont");
        let content = if self.welcoming {
            content.child(self.welcome.clone())
        } else {
            content
                .children(beside.then(|| self.render_sidebar(window, cx)))
                .children(beside.then(|| self.layout.divider(Split::Sidebar, cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(views)
                        .children(copying)
                        .children(away)
                        .child(self.updates.clone()),
                )
                .children(self.sidebar.floats().then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .occlude()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.sidebar.dismiss();
                            this.sidebar_changed(cx);
                        }))
                        .child(self.render_sidebar(window, cx).shadow_lg())
                }))
        }
        .children(captions)
        .children(self.layout.dragging(cx));
        div()
            .id("main")
            .role(Role::Application)
            .aria_label(TITLE)
            .key_context("Main")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &ShowWelcome, window, cx| {
                this.welcome(true, window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.welcoming && event.keystroke.key == "escape" {
                    this.welcome(false, window, cx);
                    return;
                }
                // Space is free only while nothing in the window has the focus.
                let space = this.focus_handle.is_focused(window);
                let page = this.page(cx);
                if page.is_some_and(|page| scroll_bar::key(event, space, &page)) {
                    window.refresh();
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if this.welcoming {
                    return;
                }
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if this.welcoming {
                    this.welcome(false, window, cx);
                }
                this.select(Section::Settings, cx);
            }))
            .on_action(cx.listener(|this, asked: &ShowSection, window, cx| {
                let section = Section::numbered().nth(asked.0);
                if let Some((_, section)) = section.filter(|(_, one)| this.is_there(*one)) {
                    if this.welcoming {
                        this.welcome(false, window, cx);
                    }
                    this.select(section, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, _, cx| {
                this.updates.update(cx, Updates::look_now);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &CloseWindow, _, cx| this.close(cx)))
            .on_mouse_move(cx.listener(|this, _, _, _| this.pointer_is_old = false))
            .size_full()
            .child(chrome::Frame::of(window).around(content, window, colors))
    }
}
