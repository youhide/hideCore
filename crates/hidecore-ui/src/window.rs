//! The main window: a sidebar with the sections, a toolbar with the search,
//! and the section's own view.

use gpui::{
    App, Bounds, ClickEvent, Context, Entity, FocusHandle, FontWeight, IntoElement, Render, Role,
    SharedString, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, size,
};

use crate::commands::Commands;
use crate::icons::{Icon, icon};
use crate::text_field::{FieldColors, TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{caption, pressable};
use crate::{CloseWindow, FocusNext, FocusPrevious, Search, chrome};

const SIDEBAR_WIDTH: f32 = 210.;
const TITLE: &str = "hideCore";

/// What the sidebar offers. A section is added here once it works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Commands,
}

impl Section {
    /// The sidebar's groups, in order.
    const GROUPS: [(&str, &[Self]); 1] = [("General", &[Self::Commands])];

    fn title(self) -> &'static str {
        match self {
            Self::Commands => "Commands",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Commands => Icon::Terminal,
        }
    }

    fn search_hint(self) -> &'static str {
        match self {
            Self::Commands => "Search commands",
        }
    }
}

pub struct MainWindow {
    section: Section,
    colors: Colors,
    focus_handle: FocusHandle,
    search: Entity<TextField>,
    commands: Entity<Commands>,
    _subscriptions: Vec<Subscription>,
}

pub fn open(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1080.), px(700.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(760.), px(480.))),
            app_id: Some(crate::APP_ID.into()),
            icon: crate::window_icon(),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| MainWindow::new(window, cx)),
    )
    .detach_and_log_err(cx);
}

fn field_colors(colors: Colors) -> FieldColors {
    FieldColors {
        text: colors.text,
        placeholder: colors.muted,
        background: colors.card,
        border: colors.border,
        focus: colors.accent,
    }
}

impl MainWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let colors = Colors::of(window.appearance());
        let section = Section::Commands;
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let search = cx
            .new(|cx| TextField::new("", section.search_hint(), field_colors(colors), window, cx));
        let commands = cx.new(|_| Commands::new(colors));
        // The app is this one window: closing it quits. It is never removed
        // on its own, which AppKit does not survive on a Mac with a Touch
        // Bar (hideTerm's `close_window`).
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            false
        });
        Self {
            section,
            colors,
            focus_handle,
            _subscriptions: vec![
                cx.observe_window_appearance(window, Self::appearance_changed),
                cx.subscribe_in(&search, window, Self::search_changed),
            ],
            search,
            commands,
        }
    }

    fn appearance_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.colors = Colors::of(window.appearance());
        let colors = self.colors;
        self.search
            .update(cx, |search, _| search.set_colors(field_colors(colors)));
        self.commands
            .update(cx, |commands, _| commands.set_colors(colors));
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
                self.commands.update(cx, |commands, cx| {
                    commands.set_filter(&filter);
                    cx.notify();
                });
            }
            TextFieldEvent::Cancelled => {
                search.update(cx, |search, cx| search.clear(cx));
                window.focus(&self.focus_handle, cx);
            }
            TextFieldEvent::Confirmed => {}
        }
    }

    fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.search.update(cx, |search, cx| search.clear(cx));
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = self.colors;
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
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .bg(colors.sidebar)
            .border_r_1()
            .border_color(colors.border)
            .child(
                div()
                    .px_4()
                    .pt_5()
                    .pb_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(26.))
                            .rounded_md()
                            .bg(colors.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Container, px(16.), colors.on_accent)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(TITLE),
                    ),
            )
            .child(
                div()
                    .id("sections")
                    .role(Role::TabList)
                    .aria_label("Sections")
                    .flex_1()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_2()
                    .children(groups),
            )
    }

    fn sidebar_row(&self, section: Section, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = self.colors;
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
                row.bg(colors.accent).text_color(colors.on_accent)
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

    fn render_toolbar(&self) -> impl IntoElement + use<> {
        let title = SharedString::from(self.section.title());
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_4()
            .px_6()
            .h(px(64.))
            .child(
                div()
                    .id("title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(title.clone())
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().w(px(260.)).child(self.search.clone()))
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.colors;
        // Where the compositor draws no frame (GNOME on Wayland), the window
        // draws its own title bar.
        let client_frame = chrome::client_frame(window);
        div()
            .id("main")
            .role(Role::Application)
            .aria_label(TITLE)
            .key_context("Main")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.search
                    .read(cx)
                    .focus_handle()
                    .clone()
                    .focus(window, cx);
            }))
            .on_action(|_: &CloseWindow, _, cx| cx.quit())
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(colors.window)
            .text_color(colors.text)
            .font_family(".SystemUIFont")
            .children(client_frame.then(|| title_bar(window, colors)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_toolbar())
                            .child(match self.section {
                                Section::Commands => {
                                    div().flex_1().min_h_0().child(self.commands.clone())
                                }
                            }),
                    ),
            )
            .children((client_frame && !window.is_maximized()).then(chrome::resize_edges))
    }
}

fn title_bar(window: &Window, colors: Colors) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_none()
        .h(px(32.))
        .bg(colors.sidebar)
        .border_b_1()
        .border_color(colors.border)
        .child(chrome::drag_area(
            "drag",
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .px_3()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(TITLE),
        ))
        .child(chrome::caption_buttons(
            window,
            chrome::Captions {
                minimize: true,
                maximize: true,
                text: colors.muted,
                hover: colors.hover,
            },
            |_, cx| cx.quit(),
        ))
}
