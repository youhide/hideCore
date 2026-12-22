//! The window's frame. The app draws its own title bar on every system: one
//! row over the whole window, where the sidebar, the list and the pane each
//! have their part. macOS puts its three buttons in it; on Windows and Linux
//! the caption buttons are drawn here, and on Linux the shadow, the corners
//! and the resize edges too, unless the compositor insists on its own.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, ClickEvent, CursorStyle, Decorations, Div, Hsla, IntoElement, MouseButton, ResizeEdge,
    SharedString, Stateful, Tiling, Window, div, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::theme::Colors;

/// The height of the top row.
pub const BAR_HEIGHT: f32 = 52.;

/// Where macOS puts the window's buttons, 14 px high: in the middle of the row.
pub const TRAFFIC_LIGHTS: (f32, f32) = (19., 19.);
const TRAFFIC_LIGHTS_WIDTH: f32 = 84.;

/// The width of a caption button, as Windows draws its own.
const CAPTION_BUTTON_WIDTH: f32 = 46.;

/// The room around a window that draws its own frame: for its shadow, and to
/// take hold of its edges.
const SHADOW: f32 = 12.;
const CORNER: f32 = 10.;
/// What that takes of a window's width, and of its height.
pub const SURROUNDINGS: f32 = if cfg!(target_os = "linux") {
    2. * SHADOW
} else {
    0.
};

/// How much of its frame a window draws: `Some` on Linux, with the edges that
/// touch the screen's or another window's, unless the compositor draws it.
#[derive(Clone, Copy)]
pub struct Frame(Option<Tiling>);

impl Frame {
    pub fn of(window: &Window) -> Self {
        match window.window_decorations() {
            Decorations::Client { tiling } if cfg!(target_os = "linux") => Self(Some(tiling)),
            _ => Self(None),
        }
    }

    fn is_drawn(self) -> bool {
        self.0.is_some()
    }

    /// Leaves room for the shadow around the window.
    pub fn shadow(self, area: Div) -> Div {
        let Some(tiling) = self.0 else { return area };
        area.when(!tiling.top, |area| area.pt(px(SHADOW)))
            .when(!tiling.bottom, |area| area.pb(px(SHADOW)))
            .when(!tiling.left, |area| area.pl(px(SHADOW)))
            .when(!tiling.right, |area| area.pr(px(SHADOW)))
    }

    /// Rounds the window's own corners, of an area on its `left`, on its
    /// `right` or both. Nothing clips them, so each background does it.
    pub fn round(self, area: Div, left: bool, right: bool) -> Div {
        let Some(tiling) = self.0 else { return area };
        let corner = px(CORNER);
        area.when(left && !tiling.left && !tiling.top, |area| {
            area.rounded_tl(corner)
        })
        .when(left && !tiling.left && !tiling.bottom, |area| {
            area.rounded_bl(corner)
        })
        .when(right && !tiling.right && !tiling.top, |area| {
            area.rounded_tr(corner)
        })
        .when(right && !tiling.right && !tiling.bottom, |area| {
            area.rounded_br(corner)
        })
    }

    /// `content`, which is all the window, in what the app draws around it.
    pub fn around(self, content: Div, window: &mut Window, colors: Colors) -> Div {
        let Some(tiling) = self.0 else {
            return content;
        };
        window.set_client_inset(px(SHADOW));
        let shadow = gpui::BoxShadow::new(px(0.), px(2.), gpui::black().opacity(0.35))
            .blur_radius(px(SHADOW / 2.));
        let content = self
            .round(content, true, true)
            .border_color(colors.border)
            .when(!tiling.top, |area| area.border_t_1())
            .when(!tiling.bottom, |area| area.border_b_1())
            .when(!tiling.left, |area| area.border_l_1())
            .when(!tiling.right, |area| area.border_r_1())
            .when(!tiling.is_tiled(), |area| area.shadow(vec![shadow]));
        self.shadow(div().size_full().relative())
            .child(content)
            .children((!tiling.is_tiled()).then(resize_edges))
    }
}

/// The room macOS needs at the left end of the row for the window's buttons.
/// In full screen they hide with the menu bar.
pub fn traffic_lights_width(window: &Window) -> f32 {
    if cfg!(target_os = "macos") && !window.is_fullscreen() {
        TRAFFIC_LIGHTS_WIDTH
    } else {
        0.
    }
}

/// Whether the app draws the caption buttons.
pub fn has_captions(window: &Window) -> bool {
    cfg!(target_os = "windows") || Frame::of(window).is_drawn()
}

/// The room they take at the right end of the row.
pub fn captions_width(window: &Window) -> f32 {
    if !has_captions(window) {
        return 0.;
    }
    let controls = window.window_controls();
    let shown = |control| usize::from(cfg!(target_os = "windows") || control);
    CAPTION_BUTTON_WIDTH * (1 + shown(controls.minimize) + shown(controls.maximize)) as f32
}

/// A part of the top row, which drags the window.
pub fn bar(id: &'static str, colors: Colors) -> Stateful<Div> {
    drag_area(
        id,
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT))
            .border_b_1()
            .border_color(colors.border),
    )
}

/// Holds what is pressed inside a [`bar`], and so does not drag the window.
pub fn controls() -> Div {
    div().flex().flex_none().items_center().occlude()
}

/// What the caption buttons show.
pub struct Captions {
    pub text: Hsla,
    pub hover: Hsla,
}

/// Closes a window that is not the main one. Every such window goes this way:
/// see `AppWindow::put_away`.
pub fn close(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        /// A few screen updates.
        const DELAY: std::time::Duration = std::time::Duration::from_millis(100);
        let shown = hidecore_platform::macos::AppWindow::of(window);
        let window = window.window_handle();
        cx.spawn(async move |cx| {
            if let Some(shown) = shown {
                shown.put_away();
            }
            cx.background_executor().timer(DELAY).await;
            let _ = cx.update_window(window, |_, window, _| window.remove_window());
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cx;
        window.remove_window();
    }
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
    let minimize = cfg!(target_os = "windows") || controls.minimize;
    let maximize = cfg!(target_os = "windows") || controls.maximize;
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
        .child(close_button(captions, close))
}

/// Only the close button, for a window that has no other.
pub fn close_button(
    captions: Captions,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let Captions { text, hover } = captions;
    button("caption-close", Icon::CaptionClose, text, hover, true)
        .map(|button| act(button, Caption::Close(Box::new(close))))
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
        .occlude()
        .when(close, |button| {
            button.hover(|button| button.bg(gpui::rgb(0xc42b1c)))
        })
        .when(!close, |button| button.hover(|button| button.bg(hover)))
        .child(icon(glyph, px(10.), text).when(close, |glyph| {
            // Over the red, the cross turns white.
            glyph.group_hover(group, |glyph| glyph.text_color(gpui::white()))
        }))
}

/// Makes `area` move the window when dragged, and do on a double click what
/// the system's title bar does. On Windows the system does it, for a drag area.
pub fn drag_area(id: &'static str, area: Div) -> Stateful<Div> {
    let area = area
        .id(id)
        .window_control_area(gpui::WindowControlArea::Drag);
    if cfg!(target_os = "windows") {
        return area;
    }
    if cfg!(target_os = "macos") {
        return area.on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        });
    }
    // On Linux whoever manages the windows takes the pointer once one moves,
    // and with it the second click: the move waits for the pointer to go.
    static HELD: AtomicBool = AtomicBool::new(false);
    area.on_mouse_down(MouseButton::Left, |event, window, _| {
        let again = event.click_count >= 2;
        HELD.store(!again, Ordering::Relaxed);
        if again {
            window.zoom_window();
        }
    })
    .on_mouse_move(|event, window, _| {
        if HELD.swap(false, Ordering::Relaxed) && event.dragging() {
            window.start_window_move();
        }
    })
    .on_mouse_down(MouseButton::Right, |event, window, _| {
        window.show_window_menu(event.position);
    })
}

/// The edges and corners that resize a window drawing its own frame:
/// strips over its shadow, with the system's resize cursors.
fn resize_edges() -> impl IntoElement {
    let edge = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div().id(id).absolute().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        )
    };
    let margin = px(SHADOW);
    let corner = px(SHADOW + CORNER / 2.);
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
