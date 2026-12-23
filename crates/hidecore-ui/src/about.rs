//! The About window: the version, who makes hideCore, and where to find and
//! support it.

use std::sync::Arc;

use gpui::{
    App, Bounds, Context, FocusHandle, FontWeight, Global, Image, ImageFormat, IntoElement,
    KeyDownEvent, Render, Role, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowHandle, WindowOptions, div, img, point, prelude::*, px, size,
};

use crate::icons::{Icon, icon};
use crate::theme::Colors;
use crate::widgets::{button, main_button, pressable};
use crate::{CloseWindow, FocusNext, FocusPrevious, chrome};

const TITLE: &str = "About hideCore";
const VERSION: &str = concat!("Version ", env!("CARGO_PKG_VERSION"));
const AUTHOR: &str = "Youri Theodora Kopoulos Kirchner Mattar";
const AUTHOR_PAGE: &str = "https://github.com/youhide";
const REPOSITORY: &str = "https://github.com/youhide/hideCore";
const SPONSOR: &str = "https://github.com/sponsors/youhide";

const SIZE: (f32, f32) = (380. + chrome::SURROUNDINGS, 460. + chrome::SURROUNDINGS);

/// The window, while it is open.
struct Open(WindowHandle<About>);

impl Global for Open {}

/// Opens the window, or brings it to the front if it is open.
pub fn open(cx: &mut App) {
    // After the event: asked from the window itself, GPUI holds that window
    // while it handles the event, and could not bring it forward.
    cx.defer(open_now);
}

fn open_now(cx: &mut App) {
    if let Some(window) = cx.try_global::<Open>().map(|open| open.0)
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(SIZE.0), px(SIZE.1)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(12.))),
            }),
            is_resizable: false,
            is_minimizable: false,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(crate::APP_ID.into()),
            icon: crate::window_icon(),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| About::new(window, cx)),
    );
    cx.spawn(async move |cx| match window.await {
        Ok(window) => cx.update(|cx| cx.set_global(Open(window))),
        Err(error) => log::error!("no About window: {error:#}"),
    })
    .detach();
}

struct About {
    focus: FocusHandle,
    icon: Arc<Image>,
}

impl About {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // The keys go to the window from the start.
        window.focus(&focus, cx);
        window.on_window_should_close(cx, |window, cx| {
            chrome::close(window, cx);
            false
        });
        Self {
            focus,
            icon: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                crate::ICON_PNG.to_vec(),
            )),
        }
    }
}

impl Render for About {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let line = |text: &'static str| div().text_center().child(text);
        let name = line("hideCore")
            .id("about-title")
            .role(Role::Heading)
            .aria_label(TITLE)
            .mt(px(14.))
            .text_size(px(28.))
            .font_weight(FontWeight::BOLD);
        let author = pressable("author", AUTHOR, colors)
            .rounded_md()
            .px_1()
            .text_sm()
            .text_center()
            .font_weight(FontWeight::MEDIUM)
            .hover(move |author| author.text_color(colors.accent))
            .on_click(|_, _, cx| cx.open_url(AUTHOR_PAGE))
            .child(AUTHOR);
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            button(id, label, colors)
                .w(px(96.))
                .h(px(32.))
                .justify_center()
                .font_weight(FontWeight::MEDIUM)
                .text_sm()
                .on_click(move |_, _, cx| cx.open_url(url))
        };
        let sponsor = main_button("sponsor", "Sponsor", colors)
            .w(px(96.))
            .px_0()
            .justify_center()
            .gap_1p5()
            .child(icon(Icon::Heart, px(13.), colors.on_accent))
            .on_click(|_, _, cx| cx.open_url(SPONSOR));
        let bar = chrome::has_captions(window).then(|| {
            div()
                .absolute()
                .top_0()
                .right_0()
                .h(px(32.))
                .child(chrome::close_button(
                    chrome::Captions {
                        text: colors.muted,
                        hover: colors.hover,
                    },
                    chrome::close,
                ))
        });
        let content = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(px(28.))
            .bg(colors.window)
            .text_color(colors.text)
            .font_family(".SystemUIFont")
            .child(chrome::drag_area(
                "about-bar",
                div().w_full().h(px(44.)).flex_none(),
            ))
            .children(bar)
            .child(img(self.icon.clone()).size(px(112.)))
            .child(name)
            .child(line(VERSION).mt_1().text_sm().text_color(colors.muted))
            .child(
                line("Docker and Linux machines, native and fast.")
                    .mt(px(14.))
                    .text_sm()
                    .text_color(colors.muted),
            )
            .child(
                line("Made with care by")
                    .mt(px(20.))
                    .text_xs()
                    .text_color(colors.muted),
            )
            .child(author)
            .child(
                div()
                    .mt(px(22.))
                    .flex()
                    .gap_2()
                    .child(link("docs", "Docs", crate::GUIDE))
                    .child(link("repository", "GitHub", REPOSITORY))
                    .child(sponsor),
            )
            .child(
                line("Free and open source · MIT or Apache-2.0")
                    .mt_auto()
                    .mb(px(18.))
                    .text_xs()
                    .text_color(colors.muted),
            );
        div()
            .key_context("About")
            .track_focus(&self.focus)
            .on_action(|_: &CloseWindow, window, cx| chrome::close(window, cx))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    chrome::close(window, cx);
                }
            })
            .size_full()
            .child(chrome::Frame::of(window).around(content, window, colors))
    }
}
