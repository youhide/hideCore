//! The parts of a window frame hideCore draws itself: the caption buttons
//! of Windows, where hideCore draws the title bar, and the whole frame on
//! Linux when the compositor draws none (GNOME on Wayland).

use gpui::{
    App, ClickEvent, CursorStyle, Decorations, Hsla, IntoElement, MouseButton, ResizeEdge,
    SharedString, Window, div, prelude::*, px,
};

use crate::icons::{Icon, icon};

/// The width of a caption button, as Windows draws its own.
pub const CAPTION_BUTTON_WIDTH: f32 = 46.;

/// How far from a window edge a press resizes the window.
const RESIZE_MARGIN: f32 = 5.;

/// Whether `window` draws its own frame: title bar, buttons and resize
/// edges. On Linux the compositor may leave it to the window, as GNOME's
/// does on Wayland.
pub fn client_frame(window: &Window) -> bool {
    cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// What the caption buttons show.
pub struct Captions {
    pub minimize: bool,
    pub maximize: bool,
    pub text: Hsla,
    pub hover: Hsla,
}

/// The minimize, maximize and close buttons, as Windows draws them. On
/// Windows the system handles them; on Linux they act on a click. `close`
/// closes the window.
pub fn caption_buttons(
    window: &Window,
    captions: Captions,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    let minimize = captions.minimize && (cfg!(target_os = "windows") || controls.minimize);
    let maximize = captions.maximize && (cfg!(target_os = "windows") || controls.maximize);
    let (text, hover) = (captions.text, captions.hover);
    div()
        .flex()
        .flex_none()
        .h_full()
        .when(minimize, |buttons| {
            buttons.child(
                button(
                    "caption-minimize",
                    Icon::CaptionMinimize,
                    text,
                    hover,
                    false,
                )
                .map(|button| act(button, Caption::Minimize)),
            )
        })
        .when(maximize, |buttons| {
            let glyph = if maximized {
                Icon::CaptionRestore
            } else {
                Icon::CaptionMaximize
            };
            buttons.child(
                button("caption-maximize", glyph, text, hover, false)
                    .map(|button| act(button, Caption::Maximize)),
            )
        })
        .child(
            button("caption-close", Icon::CaptionClose, text, hover, true)
                .map(|button| act(button, Caption::Close(Box::new(close)))),
        )
}

/// What closes the window.
type Close = Box<dyn Fn(&mut Window, &mut App)>;

enum Caption {
    Minimize,
    Maximize,
    Close(Close),
}

/// Wires a caption button: Windows takes a press on it itself, as on its
/// own title bars; elsewhere it acts on a click.
fn act(button: gpui::Stateful<gpui::Div>, caption: Caption) -> gpui::Stateful<gpui::Div> {
    if cfg!(target_os = "windows") {
        let area = match caption {
            Caption::Minimize => gpui::WindowControlArea::Min,
            Caption::Maximize => gpui::WindowControlArea::Max,
            Caption::Close(_) => gpui::WindowControlArea::Close,
        };
        button.window_control_area(area)
    } else {
        button.on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            match &caption {
                Caption::Minimize => window.minimize_window(),
                Caption::Maximize => window.zoom_window(),
                Caption::Close(close) => close(window, cx),
            }
        })
    }
}

fn button(
    id: &'static str,
    glyph: Icon,
    text: Hsla,
    hover: Hsla,
    close: bool,
) -> gpui::Stateful<gpui::Div> {
    let group = SharedString::from(id);
    div()
        .id(id)
        .group(group.clone())
        .relative()
        .flex_none()
        .w(px(CAPTION_BUTTON_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(close, |button| {
            button.hover(|button| button.bg(gpui::rgb(0xc42b1c)))
        })
        .when(!close, |button| button.hover(|button| button.bg(hover)))
        .child(icon(glyph, px(10.), text).when(close, |glyph| {
            // Over the red, the cross turns white.
            glyph.group_hover(group, |glyph| glyph.text_color(gpui::white()))
        }))
}

/// Makes `area` move the window when dragged, and zoom it on a double
/// click, as a title bar does. On Windows the system does it, for a drag
/// area.
pub fn drag_area(id: impl Into<gpui::ElementId>, area: gpui::Div) -> gpui::Stateful<gpui::Div> {
    area.id(id)
        .window_control_area(gpui::WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if cfg!(target_os = "windows") {
                return;
            }
            if event.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

/// The edges and corners that resize a window drawing its own frame:
/// thin strips over its sides, with the system's resize cursors.
pub fn resize_edges() -> impl IntoElement {
    let edge = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div().id(id).absolute().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        )
    };
    let margin = px(RESIZE_MARGIN);
    let corner = px(RESIZE_MARGIN * 2.);
    div()
        .absolute()
        .inset_0()
        .child(
            edge("resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                .top_0()
                .left(corner)
                .right(corner)
                .h(margin),
        )
        .child(
            edge(
                "resize-bottom",
                ResizeEdge::Bottom,
                CursorStyle::ResizeUpDown,
            )
            .bottom_0()
            .left(corner)
            .right(corner)
            .h(margin),
        )
        .child(
            edge(
                "resize-left",
                ResizeEdge::Left,
                CursorStyle::ResizeLeftRight,
            )
            .left_0()
            .top(corner)
            .bottom(corner)
            .w(margin),
        )
        .child(
            edge(
                "resize-right",
                ResizeEdge::Right,
                CursorStyle::ResizeLeftRight,
            )
            .right_0()
            .top(corner)
            .bottom(corner)
            .w(margin),
        )
        .child(
            edge(
                "resize-top-left",
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .top_0()
            .left_0()
            .size(corner),
        )
        .child(
            edge(
                "resize-top-right",
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .top_0()
            .right_0()
            .size(corner),
        )
        .child(
            edge(
                "resize-bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .bottom_0()
            .left_0()
            .size(corner),
        )
        .child(
            edge(
                "resize-bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .bottom_0()
            .right_0()
            .size(corner),
        )
}
