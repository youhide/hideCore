//! How wide the sidebar and an open item are: as the user dragged them, also in the last
//! run, and as in hideGit.

use gpui::{
    App, Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, Role, Window, div,
    prelude::*, px,
};

use crate::chrome;
use crate::remembered::Remembered;
use crate::theme::Colors;

/// A view with parts that can be dragged to other widths.
pub trait Splits: Sized + 'static {
    fn layout(&mut self) -> &mut Layout;

    /// The width of what the sidebar leaves.
    fn room(&self, window: &Window) -> f32;
}

/// The line between two parts of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    Sidebar,
    /// Between a list and the item open beside it.
    Pane,
}

pub struct Layout {
    sidebar: f32,
    /// The open item's share of what the sidebar leaves.
    pane: f32,
    held: Option<Held>,
}

/// A line while it is dragged.
struct Held {
    split: Split,
    /// Where the pointer took hold of it, and what it stood for then.
    from: f32,
    was: f32,
}

impl Layout {
    const SIDEBAR: f32 = 210.;
    const PANE: f32 = 0.56;
    const SIDEBAR_BOUNDS: (f32, f32) = (170., 360.);
    /// What the sidebar leaves beside it, and an open item and its list each other.
    const BESIDE_THE_SIDEBAR: f32 = 560.;
    const LEAST_PANE: f32 = 320.;
    const LEAST_LIST: f32 = 260.;

    pub fn remembered(cx: &App) -> Self {
        let remembered = Remembered::get(cx);
        Self {
            sidebar: remembered.sidebar_width.unwrap_or(Self::SIDEBAR),
            pane: remembered.pane.unwrap_or(Self::PANE),
            held: None,
        }
    }

    /// The sidebar's width in a window that is `window` wide. One left in a larger window
    /// gives way in a smaller one, and is back when there is room.
    pub fn sidebar_in(&self, window: f32) -> f32 {
        let (least, most) = Self::SIDEBAR_BOUNDS;
        let room = window - chrome::SURROUNDINGS - Self::BESIDE_THE_SIDEBAR;
        self.sidebar.clamp(least, room.clamp(least, most))
    }

    /// The open item's, where it shares `room` with its list.
    pub fn pane_in(&self, room: f32) -> f32 {
        let least = Self::LEAST_PANE.min(room / 2.);
        let most = (room - Self::LEAST_LIST).max(least);
        (self.pane * room).clamp(least, most)
    }

    fn holds(&self, split: Split) -> bool {
        self.held.as_ref().is_some_and(|held| held.split == split)
    }

    /// Takes hold of a line at `x`, in a window with this much width and room.
    fn grab(&mut self, split: Split, x: f32, window: f32, room: f32) {
        let was = match split {
            Split::Sidebar => self.sidebar_in(window),
            Split::Pane => self.pane_in(room),
        };
        self.held = Some(Held {
            split,
            from: x,
            was,
        });
    }

    /// The pointer is at `x` now.
    fn drag(&mut self, x: f32, window: f32, room: f32) {
        let Some(held) = &self.held else { return };
        let by = x - held.from;
        match held.split {
            Split::Sidebar => {
                self.sidebar = held.was + by;
                self.sidebar = self.sidebar_in(window);
            }
            Split::Pane => {
                self.pane = (held.was - by) / room;
                self.pane = self.pane_in(room) / room;
            }
        }
    }

    fn let_go(&mut self, cx: &mut App) {
        if self.held.take().is_some() {
            self.save(cx);
        }
    }

    /// As it was before anyone dragged it.
    fn reset(&mut self, split: Split, cx: &mut App) {
        match split {
            Split::Sidebar => self.sidebar = Self::SIDEBAR,
            Split::Pane => self.pane = Self::PANE,
        }
        self.held = None;
        self.save(cx);
    }

    /// The line that is dragged to share the window out in another way.
    pub fn divider<V: Splits>(
        &self,
        split: Split,
        cx: &mut Context<V>,
    ) -> impl IntoElement + use<V> {
        let colors = Colors::get(cx);
        let id = match split {
            Split::Sidebar => "sidebar-divider",
            Split::Pane => "pane-divider",
        };
        let color = if self.holds(split) {
            colors.accent
        } else {
            colors.border
        };
        div()
            .id(id)
            .role(Role::Splitter)
            .aria_label("Resize")
            .relative()
            .flex_none()
            .h_full()
            .w(px(1.))
            .bg(color)
            // Wider than the line, or nobody could hit it.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(-3.))
                    .h_full()
                    .w(px(7.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view: &mut V, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let x = event.position.x.as_f32();
                            let width = window.viewport_size().width.as_f32();
                            let room = view.room(window);
                            if event.click_count == 2 {
                                view.layout().reset(split, cx);
                            } else {
                                view.layout().grab(split, x, width, room);
                            }
                            cx.notify();
                        }),
                    ),
            )
    }

    /// Over the whole window while a line is dragged: the pointer runs ahead of it.
    pub fn dragging<V: Splits>(&self, cx: &mut Context<V>) -> Option<impl IntoElement + use<V>> {
        self.held.as_ref()?;
        let shield = div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_move(
                cx.listener(|view: &mut V, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let x = event.position.x.as_f32();
                        let width = window.viewport_size().width.as_f32();
                        let room = view.room(window);
                        view.layout().drag(x, width, room);
                    } else {
                        // It was let go outside the window.
                        view.layout().let_go(cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view: &mut V, _, _, cx| {
                    view.layout().let_go(cx);
                    cx.notify();
                }),
            );
        Some(shield)
    }

    fn save(&self, cx: &mut App) {
        let (sidebar, pane) = (self.sidebar, self.pane);
        Remembered::change(cx, |remembered| {
            remembered.sidebar_width = (sidebar != Self::SIDEBAR).then_some(sidebar);
            remembered.pane = (pane != Self::PANE).then_some(pane);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: f32 = 1200. + chrome::SURROUNDINGS;

    fn layout() -> Layout {
        Layout {
            sidebar: Layout::SIDEBAR,
            pane: Layout::PANE,
            held: None,
        }
    }

    #[test]
    fn a_line_follows_the_pointer_and_stops_where_too_little_is_left() {
        let mut layout = layout();
        layout.grab(Split::Sidebar, 212., WINDOW, 990.);
        assert!(layout.holds(Split::Sidebar) && !layout.holds(Split::Pane));
        layout.drag(252., WINDOW, 990.);
        assert_eq!(layout.sidebar_in(WINDOW), 250.);
        layout.drag(5., WINDOW, 990.);
        assert_eq!(layout.sidebar_in(WINDOW), 170.);
        layout.drag(1100., WINDOW, 990.);
        assert_eq!(layout.sidebar_in(WINDOW), 360.);

        let mut layout = self::layout();
        layout.grab(Split::Pane, 640., WINDOW, 1000.);
        layout.drag(540., WINDOW, 1000.);
        assert!((layout.pane_in(1000.) - 660.).abs() < 0.01);
        layout.drag(0., WINDOW, 1000.);
        assert!((layout.pane_in(1000.) - 740.).abs() < 0.01);
        layout.drag(2000., WINDOW, 1000.);
        assert!((layout.pane_in(1000.) - 320.).abs() < 0.01);
    }

    struct Shown(Layout);

    impl Splits for Shown {
        fn layout(&mut self) -> &mut Layout {
            &mut self.0
        }

        fn room(&self, window: &Window) -> f32 {
            let width = window.viewport_size().width.as_f32();
            width - chrome::SURROUNDINGS - self.0.sidebar_in(width) - 1.
        }
    }

    impl Render for Shown {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let width = self.0.sidebar_in(window.viewport_size().width.as_f32());
            div()
                .relative()
                .flex()
                .size_full()
                .child(div().flex_none().w(px(width)))
                .child(self.0.divider(Split::Sidebar, cx))
                .children(self.0.dragging(cx))
        }
    }

    #[gpui::test]
    fn the_mouse_drags_a_line_and_a_double_click_puts_it_back(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Colors::of(gpui::WindowAppearance::Dark));
            Remembered::for_a_test(cx);
        });
        let (view, cx) = cx.add_window_view(|_, _| Shown(layout()));
        cx.simulate_resize(gpui::size(px(WINDOW), px(600.)));
        let none = gpui::Modifiers::default();
        let at = |x: f32| gpui::point(px(x), px(300.));
        let sidebar = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.0.sidebar_in(WINDOW))
        };
        let remembered =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| Remembered::get(cx).sidebar_width);

        // Beside the line there is nothing to take hold of.
        cx.simulate_mouse_down(at(190.), MouseButton::Left, none);
        cx.simulate_mouse_move(at(260.), MouseButton::Left, none);
        cx.simulate_mouse_up(at(260.), MouseButton::Left, none);
        assert_eq!(sidebar(cx), 210.);

        cx.simulate_mouse_down(at(212.), MouseButton::Left, none);
        cx.simulate_mouse_move(at(282.), MouseButton::Left, none);
        assert_eq!((sidebar(cx), remembered(cx)), (280., None));
        cx.simulate_mouse_up(at(282.), MouseButton::Left, none);
        assert_eq!(remembered(cx), Some(280.));
        cx.simulate_mouse_move(at(330.), None, none);
        assert_eq!(sidebar(cx), 280.);

        // The button came up where the window did not hear it.
        cx.simulate_mouse_down(at(280.), MouseButton::Left, none);
        cx.simulate_mouse_move(at(300.), MouseButton::Left, none);
        cx.simulate_mouse_move(at(340.), None, none);
        assert_eq!((sidebar(cx), remembered(cx)), (300., Some(300.)));

        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at(300.),
            click_count: 2,
            ..MouseDownEvent::default()
        });
        assert_eq!((sidebar(cx), remembered(cx)), (210., None));
    }

    #[test]
    fn a_smaller_window_narrows_it_and_a_larger_one_brings_it_back() {
        let mut layout = layout();
        layout.sidebar = 340.;
        assert_eq!(layout.sidebar_in(800. + chrome::SURROUNDINGS), 240.);
        assert_eq!(layout.sidebar_in(300.), 170.);
        assert_eq!(layout.sidebar_in(WINDOW), 340.);
        assert_eq!(layout.pane_in(400.), 200.);
        assert_eq!(layout.pane_in(100.), 50.);
    }
}
