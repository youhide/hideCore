//! The main window: a sidebar with the sections, the section's own view, and
//! an open item beside it. Each has its part of the row at the top, which is
//! the window's title bar too.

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

use crate::activity::Activity;
use crate::builds::Builds;
use crate::commands::Commands;
use crate::containers::Containers;
use crate::engine;
use crate::icons::{Icon, icon};
use crate::images::Images;
use crate::layout::{Layout, Split, Splits};
use crate::list::{List, ListEvent};
use crate::machines::Machines;
#[cfg(target_os = "linux")]
use crate::menu_bar::Early;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::menu_bar::{self, MenuBar};
use crate::networks::Networks;
use crate::new_machine::{NewMachine, NewMachineEvent};
use crate::placement::Placement;
use crate::projects::Projects;
use crate::remembered::Remembered;
use crate::scroll_bar;
use crate::settings::{Settings, SettingsEvent};
use crate::shown;
use crate::sidebar::Sidebar;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::updates::Updates;
use crate::volumes::Volumes;
use crate::welcome::{Welcome, WelcomeEvent};
use crate::widgets::{button, caption, icon_button, pressable, strip};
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
    Machines,
    Activity,
    Commands,
    Settings,
}

impl Section {
    /// The sidebar's groups, in order.
    const GROUPS: [(&str, &[Self]); 3] = [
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
        ("Linux", &[Self::Machines]),
        ("General", &[Self::Activity, Self::Commands, Self::Settings]),
    ];

    /// The sidebar's, with their places in it. The settings have a shortcut of their
    /// own, as everywhere.
    pub fn numbered() -> impl Iterator<Item = (usize, Self)> {
        let sections = Self::GROUPS.iter().flat_map(|(_, sections)| *sections);
        sections
            .copied()
            .filter(|section| *section != Self::Settings)
            .enumerate()
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Containers => "Containers",
            Self::Images => "Images",
            Self::Volumes => "Volumes",
            Self::Networks => "Networks",
            Self::Builds => "Builds",
            Self::Machines => "Machines",
            Self::Activity => "Activity",
            Self::Commands => "Commands",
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
            Self::Machines => Icon::Machine,
            Self::Activity => Icon::Activity,
            Self::Commands => Icon::Terminal,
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
            Self::Machines => "Search machines",
            Self::Activity => "Search activity",
            Self::Commands => "Search commands",
            Self::Settings => crate::settings::SEARCH_HINT,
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
    store: Entity<Store>,
    search: Entity<TextField>,
    projects: Entity<List<Projects>>,
    containers: Entity<List<Containers>>,
    images: Entity<List<Images>>,
    volumes: Entity<List<Volumes>>,
    networks: Entity<List<Networks>>,
    builds: Entity<List<Builds>>,
    machines: Entity<List<Machines>>,
    /// The form that makes one, while it is open or making.
    new_machine: Option<(Entity<NewMachine>, [Subscription; 2])>,
    /// Whether it is out of sight, while it makes one.
    new_machine_away: bool,
    activity: Entity<Activity>,
    commands: Entity<Commands>,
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
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    menu_bar: Entity<MenuBar>,
    _subscriptions: Vec<Subscription>,
}

/// Brings the main window forward for what another one was asked and cannot do.
pub fn hand_over(action: &impl Action, cx: &mut App) {
    let action = action.boxed_clone();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    menu_bar::show_window(cx);
    shown::in_window(cx, move |window, cx| {
        window.activate_window();
        window.dispatch_action(action, cx);
    });
}

/// Opens the app's window, where it was the last time. `main` is what one showed
/// before it. `show` is false where the app opens only for its item in the menu bar or
/// the tray.
pub fn open(main: Option<Entity<MainWindow>>, show: bool, cx: &mut App) {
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
        #[cfg(target_os = "linux")]
        let Early { store, menu_bar } = Early::take(cx);
        #[cfg(not(target_os = "linux"))]
        let store = cx.new(Store::new);
        #[cfg(target_os = "macos")]
        let menu_bar = cx.new(|cx| MenuBar::new(store.clone(), cx));
        let search =
            cx.new(|cx| TextField::new("", section.search_hint(), window, cx).into_search());
        let projects = cx.new(|cx| List::new(store.clone(), cx));
        let containers = cx.new(|cx| List::new(store.clone(), cx));
        let images = cx.new(|cx| List::new(store.clone(), cx));
        let volumes = cx.new(|cx| List::new(store.clone(), cx));
        let networks = cx.new(|cx| List::new(store.clone(), cx));
        let builds = cx.new(|cx| List::new(store.clone(), cx));
        let machines = cx.new(|cx| List::new(store.clone(), cx));
        let activity = cx.new(|cx| Activity::new(store.clone(), window, cx));
        let commands = cx.new(|_| Commands::new());
        let updates = cx.new(|cx| Updates::new(store.clone(), cx));
        let welcome = cx.new(|cx| Welcome::new(store.clone(), cx));
        let settings = cx.new(|cx| Settings::new(&store, updates.clone(), window, cx));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        menu_bar.update(cx, |_, cx| MenuBar::follow(&settings, cx));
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
                shown::subscribe(&projects, cx, Self::show_in_place),
                shown::subscribe(&containers, cx, Self::show_in_place),
                shown::subscribe(&images, cx, Self::show_in_place),
                shown::subscribe(&volumes, cx, Self::show_in_place),
                shown::subscribe(&networks, cx, Self::show_in_place),
                shown::subscribe(&builds, cx, Self::show_in_place),
                shown::subscribe(&activity, cx, Self::show_in_place),
                shown::subscribe(&machines, cx, Self::show_in_place),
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
                // Its line shows how a copy goes while it is closed.
                cx.observe(&welcome, |_, _, cx| cx.notify()),
                // The foot of the sidebar tells the engine's state.
                cx.observe(&store, |_, _, cx| cx.notify()),
            ],
            store,
            search,
            projects,
            containers,
            images,
            volumes,
            networks,
            builds,
            machines,
            new_machine: None,
            new_machine_away: false,
            activity,
            commands,
            settings,
            updates,
            welcome,
            welcoming: false,
            pointer_is_old: false,
            moved: None,
            settling: None,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            menu_bar,
        };
        // Where the user was the last time.
        let last = Remembered::get(cx).section.as_deref();
        let last = Section::numbered().find(|(_, section)| Some(section.title()) == last);
        if let Some((_, section)) = last {
            this.select(section, cx);
        }
        this.show_in(window, cx);
        #[cfg(feature = "pictures")]
        pictures::take(window, cx);
        if !Remembered::get(cx).welcomed {
            Remembered::change(cx, |remembered| remembered.welcomed = true);
            this.welcome(true, window, cx);
        }
        this
    }

    /// Makes `window` its own: the first, and on Linux each that comes after it.
    fn show_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        shown::set(window, cx);
        cx.set_global(Colors::chosen(window, cx));
        window.set_window_title(self.section.title());
        self.sidebar.fit(window.viewport_size().width.as_f32());
        crate::set_menus(self.sidebar.shows(), cx);
        window.focus(&self.focus_handle, cx);
        let visible = window.visibility().is_visible();
        self.activity
            .update(cx, |activity, cx| activity.set_window_shows(visible, cx));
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
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if self.menu_bar.read(cx).shows() {
            #[cfg(target_os = "linux")]
            self.activity
                .update(cx, |activity, cx| activity.set_window_shows(false, cx));
            menu_bar::put_away(cx);
            return;
        }
        cx.quit();
    }

    /// Shows the welcome over everything else, or puts it away.
    fn welcome(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.welcoming = show;
        self.welcome
            .update(cx, |welcome, cx| welcome.set_open(show, cx));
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
        crate::set_menus(self.sidebar.shows(), cx);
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
                match self.section {
                    Section::Projects => filter!(projects),
                    Section::Containers => filter!(containers),
                    Section::Images => filter!(images),
                    Section::Volumes => filter!(volumes),
                    Section::Networks => filter!(networks),
                    Section::Builds => filter!(builds),
                    Section::Machines => filter!(machines),
                    Section::Activity => filter!(activity),
                    Section::Commands => filter!(commands),
                    Section::Settings => filter!(settings),
                }
            }
            TextFieldEvent::Cancelled => {
                search.update(cx, |search, cx| search.clear(cx));
                window.focus(&self.focus_handle, cx);
            }
            TextFieldEvent::Confirmed => {}
        }
    }

    fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        // The search is about one section: it empties the old one's filter.
        self.search.update(cx, |search, cx| {
            search.clear(cx);
            search.set_placeholder(section.search_hint());
        });
        self.section = section;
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
        self.activity.update(cx, |activity, cx| {
            activity.set_open(section == Section::Activity, cx);
        });
        match section {
            Section::Volumes => self.volumes.update(cx, |volumes, cx| volumes.opened(cx)),
            Section::Settings => self.settings.update(cx, |settings, cx| settings.opened(cx)),
            Section::Commands => scroll_bar::to_top(self.commands.read(cx).scroll()),
            _ => {}
        }
        cx.notify();
    }

    /// Shows the form that makes a machine, or how the one it makes goes.
    fn make_machine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_machine.is_none() {
            let store = self.store.clone();
            let form = cx.new(|cx| NewMachine::new(store, window, cx));
            let events = shown::subscribe(&form, cx, Self::form_asked);
            // The list has a row for what it makes, and other sections a line.
            let news = cx.observe(&form, |this: &mut Self, form, cx| {
                let making = form.read(cx).making();
                this.machines
                    .update(cx, |machines, cx| machines.set_new(making, cx));
                cx.notify();
            });
            self.new_machine = Some((form, [events, news]));
        }
        self.new_machine_away = false;
        // An open machine gives its place to it.
        self.machines
            .update(cx, |machines, cx| machines.make_room(true, cx));
        if let Some((form, _)) = &self.new_machine {
            form.update(cx, |form, cx| form.focus(window, cx));
        }
        cx.notify();
    }

    fn form_asked(
        &mut self,
        form: &Entity<NewMachine>,
        event: &NewMachineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Something else may have been opened meanwhile.
        let in_its_place = self.machines.read(cx).pane(cx).is_some();
        match event {
            // What is being made goes on, and + shows it again.
            NewMachineEvent::Close if form.read(cx).is_making() => self.new_machine_away = true,
            NewMachineEvent::Close => self.new_machine = None,
            NewMachineEvent::Failed if in_its_place => return,
            NewMachineEvent::Failed => {
                self.new_machine_away = false;
                self.machines
                    .update(cx, |machines, cx| machines.make_room(true, cx));
                return cx.notify();
            }
            NewMachineEvent::Made(name) => {
                self.new_machine = None;
                self.machines
                    .update(cx, |machines, cx| machines.set_new(None, cx));
                if !in_its_place && self.section == Section::Machines {
                    self.machines.update(cx, |machines, cx| {
                        machines.select(name.clone(), window, cx);
                    });
                }
            }
        }
        self.machines
            .update(cx, |machines, cx| machines.make_room(false, cx));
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
        match event {
            ListEvent::Container(id) => {
                self.select(Section::Containers, cx);
                self.containers.update(cx, |containers, cx| {
                    containers.select(id.clone(), window, cx)
                });
            }
            ListEvent::Machine(name) => {
                self.select(Section::Machines, cx);
                self.machines
                    .update(cx, |machines, cx| machines.select(name.clone(), window, cx));
            }
            ListEvent::New => self.make_machine(window, cx),
        }
    }

    /// How the machine that is being made goes, while its own place does not show it.
    fn render_making(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (form, _) = self.new_machine.as_ref()?;
        let open = self.machines.read(cx).pane(cx).is_some();
        if self.section == Section::Machines && !self.new_machine_away && !open {
            return None;
        }
        let (text, tone) = form.read(cx).line()?;
        let colors = Colors::get(cx);
        let show = button("show-making", "Show", colors).on_click(cx.listener(
            |this, _: &ClickEvent, window, cx| {
                this.select(Section::Machines, cx);
                this.make_machine(window, cx);
            },
        ));
        Some(strip(
            "making",
            text,
            tone,
            vec![show.into_any_element()],
            colors,
        ))
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let width = window.viewport_size().width.as_f32();
        let width = self.layout.sidebar_in(width);
        let groups = Section::GROUPS.map(|(title, sections)| {
            let rows: Vec<_> = sections
                .iter()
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
            .child(engine::footer(&self.store, cx))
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
        let making = self.section == Section::Machines && self.store.read(cx).live().is_some();
        let new = making.then(|| {
            chrome::controls().pl_2().child(
                icon_button("new-machine", Icon::Plus, "New machine", colors).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.make_machine(window, cx)),
                ),
            )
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
            .child(
                div().flex().flex_1().min_w_0().justify_end().child(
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
            Section::Settings => self.settings.read(cx).scroll().cloned(),
            Section::Commands => Some(self.commands.read(cx).scroll().clone()),
            _ => None,
        }
    }

    /// The section's view, and the item open in it.
    fn content(&self, cx: &App) -> (AnyView, Option<AnyView>) {
        macro_rules! list {
            ($view:ident) => {
                (self.$view.clone().into(), self.$view.read(cx).pane(cx))
            };
        }
        match self.section {
            Section::Projects => list!(projects),
            Section::Containers => list!(containers),
            Section::Images => list!(images),
            Section::Volumes => list!(volumes),
            Section::Networks => list!(networks),
            Section::Builds => list!(builds),
            Section::Machines => {
                let (list, pane) = list!(machines);
                let form = self.new_machine.as_ref().filter(|_| !self.new_machine_away);
                (list, pane.or(form.map(|(form, _)| form.clone().into())))
            }
            Section::Activity => (self.activity.clone().into(), None),
            Section::Commands => (self.commands.clone().into(), None),
            Section::Settings => (self.settings.clone().into(), None),
        }
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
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
        let making = self.render_making(cx);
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
                        .children(making)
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
                if let Some((_, section)) = section {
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
