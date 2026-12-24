//! What scrolls shows that it does: a bar along each side in which the content does not
//! fit. It can be dragged, a click beside its thumb goes on by a page, and the keys
//! scroll too. GPUI scrolls by itself only with the wheel.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, DispatchPhase, Div, ElementId, Entity, FocusHandle,
    Global, Hitbox, HitboxBehavior, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderOnce, Role, ScrollHandle, SharedString,
    Stateful, UniformListScrollHandle, Window, actions, canvas, div, fill, point, prelude::*, px,
    size,
};

use crate::theme::Colors;

/// How wide a bar is with the room around it. Rows keep as much free at their ends.
const GUTTER: f32 = 12.;
const THICKNESS: f32 = 6.;
/// Under the pointer.
const THICK: f32 = 8.;
/// A thumb stays large enough to be taken.
const SHORTEST: f32 = 28.;
/// What an arrow key scrolls.
const LINE: f32 = 40.;
/// What two pages have in common, to find the place again.
const OVERLAP: f32 = 40.;

actions!(
    scroll_bar,
    [
        /// Asks what has the keyboard where it is, for the page around it to show it. It goes
        /// from there outwards.
        ShowFocused
    ]
);

/// Where that is.
struct Place(Bounds<Pixels>);

impl Global for Place {}

/// Makes a page around `element` scroll to it when the keyboard comes to it by a key.
pub fn shown_with_keyboard(element: Stateful<Div>) -> Stateful<Div> {
    let place = Rc::new(Cell::new(None));
    let drawn = place.clone();
    element
        .relative()
        .on_action(move |_: &ShowFocused, _, cx| {
            if let Some(bounds) = place.get() {
                cx.set_global(Place(bounds));
            }
            cx.propagate();
        })
        .child(
            canvas(
                move |bounds, _, _| drawn.set(Some(bounds)),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
}

/// Content that scrolls and its bars.
#[derive(IntoElement)]
pub struct Scrolling {
    id: ElementId,
    label: SharedString,
    /// `None` keeps one for as long as it shows under its `id`.
    handle: Option<ScrollHandle>,
    content: Content,
    keys: bool,
}

enum Content {
    /// Scrolls inside of this.
    Page(Div),
    /// Scrolls by itself, with the handle.
    List(AnyElement),
}

/// A page that may be longer than its place. Under another `id` it starts at the top.
/// `label` is what a screen reader says.
pub fn page(id: impl Into<ElementId>, label: &'static str, content: Div) -> Scrolling {
    Scrolling {
        id: id.into(),
        label: label.into(),
        handle: None,
        content: Content::Page(content),
        keys: true,
    }
}

/// A list of lines or rows, which has to track `scroll` and fill its place.
pub fn list(
    id: impl Into<ElementId>,
    label: &'static str,
    scroll: &UniformListScrollHandle,
    content: impl IntoElement,
) -> Scrolling {
    Scrolling {
        id: id.into(),
        label: label.into(),
        handle: Some(base(scroll)),
        content: Content::List(content.into_any_element()),
        keys: true,
    }
}

fn base(scroll: &UniformListScrollHandle) -> ScrollHandle {
    scroll.0.borrow().base_handle.clone()
}

impl Scrolling {
    /// Lets the view that shows it scroll it too.
    pub fn with(mut self, handle: &ScrollHandle) -> Self {
        self.handle = Some(handle.clone());
        self
    }

    /// Leaves the keys to who has them already, such as a table.
    pub fn without_keys(mut self) -> Self {
        self.keys = false;
        self
    }
}

/// What it remembers from one frame to the next.
struct State {
    handle: ScrollHandle,
    focus: FocusHandle,
    /// The bar that is dragged, and where on its thumb.
    drag: Option<(Axis, f32)>,
    /// The bar under the pointer.
    over: Option<Axis>,
    /// Whether there is one across, which a list ends above: its last line would be
    /// under it.
    across: bool,
    /// Who had the keyboard in the last frame.
    focused: Option<FocusHandle>,
}

impl RenderOnce for Scrolling {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Colors::get(cx);
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| State {
            handle: ScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            drag: None,
            over: None,
            across: false,
            focused: None,
        });
        let handle = self.handle.unwrap_or_else(|| state.read(cx).handle.clone());
        let is_page = matches!(self.content, Content::Page(_));
        let focused = window.focused(cx);
        if is_page && state.read(cx).focused != focused {
            state.update(cx, |state, _| state.focused = focused);
            // Not under a pointer that has just pressed it.
            if window.last_input_was_keyboard() {
                // Once this frame is drawn, by which it knows where it is.
                window.defer(cx, |window, cx| {
                    if cx.has_global::<Place>() {
                        cx.remove_global::<Place>();
                    }
                    window.dispatch_action(Box::new(ShowFocused), cx);
                });
            }
        }
        let content = match self.content {
            Content::Page(content) => div()
                .id("page")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&handle)
                .child(content)
                .into_any_element(),
            Content::List(list) => div()
                .size_full()
                .when(state.read(cx).across, |list| list.pb(px(GUTTER)))
                .child(list)
                .into_any_element(),
        };
        let area = div()
            .id(self.id)
            .role(Role::ScrollView)
            .aria_label(self.label)
            .relative()
            .size_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(content)
            .child(bars(state.clone(), handle.clone(), colors))
            .when(is_page, |area| {
                let handle = handle.clone();
                area.on_action(move |_: &ShowFocused, window, cx| {
                    if cx.has_global::<Place>() {
                        let Place(place) = cx.remove_global();
                        if show(&handle, place) {
                            window.refresh();
                        }
                    }
                })
            });
        if !self.keys {
            return area;
        }
        let focus = state.read(cx).focus.clone();
        area.track_focus(&focus)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |area| area.border_color(colors.accent))
            .on_key_down(move |event, window, cx| {
                // Space is also what a button inside is pressed with, and what a text
                // field takes.
                if key(event, focus.is_focused(window), &handle) {
                    window.refresh();
                    cx.stop_propagation();
                }
            })
    }
}

/// Goes in a part of the page that `handle` scrolls, which has to be `relative`: once
/// `wanted` is set, all of that part comes into sight.
pub fn in_sight(handle: &ScrollHandle, wanted: &Rc<Cell<bool>>) -> impl IntoElement {
    let (handle, wanted) = (handle.clone(), wanted.clone());
    canvas(
        move |part, window, cx| {
            if !wanted.take() {
                return;
            }
            if show(&handle, part) {
                window.defer(cx, |window, _| window.refresh());
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// Scrolls as far as it takes for all of `part` to show. Returns whether it had to.
fn show(handle: &ScrollHandle, part: Bounds<Pixels>) -> bool {
    let ends = |area: Bounds<Pixels>| (f32::from(area.top()), f32::from(area.bottom()));
    let by = out_of_sight(ends(handle.bounds()), ends(part));
    if by != 0. {
        let along = Along::of(handle, Axis::Down);
        along.scroll(handle, along.offset + by);
    }
    by != 0.
}

/// How far to scroll for the part to show, with a little of what is beside it.
fn out_of_sight(view: (f32, f32), part: (f32, f32)) -> f32 {
    const BESIDE: f32 = 8.;
    if part.0 < view.0 {
        part.0 - view.0 - BESIDE
    } else if part.1 > view.1 {
        part.1 - view.1 + BESIDE
    } else {
        0.
    }
}

pub fn to_top(handle: &ScrollHandle) {
    handle.set_offset(Point::default());
}

/// Scrolls `handle` as `event` asks, for a view that has the keys itself. `space` says
/// whether that key is free. Returns whether the event was about scrolling.
pub fn key(event: &KeyDownEvent, space: bool, handle: &ScrollHandle) -> bool {
    let modifiers = event.keystroke.modifiers;
    let shift = modifiers.shift;
    if modifiers.control || modifiers.alt || modifiers.platform {
        return false;
    }
    let along = Along::of(handle, Axis::Down);
    let Some(offset) = along.after(&event.keystroke.key, shift, space) else {
        return false;
    };
    // The keys are its own also where there is nothing more to see.
    along.scroll(handle, offset);
    true
}

/// The same for a list.
pub fn key_in_list(event: &KeyDownEvent, scroll: &UniformListScrollHandle) -> bool {
    key(event, true, &base(scroll))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Down,
    Across,
}

impl Axis {
    fn of(self, at: Point<Pixels>) -> f32 {
        f32::from(match self {
            Self::Down => at.y,
            Self::Across => at.x,
        })
    }
}

/// How much there is to see in one direction, and what shows of it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Along {
    axis: Axis,
    /// What shows at once.
    view: f32,
    /// How far it scrolls.
    most: f32,
    /// How far it is.
    offset: f32,
}

impl Along {
    fn of(handle: &ScrollHandle, axis: Axis) -> Self {
        let bounds = handle.bounds();
        Self {
            axis,
            view: axis.of(point(bounds.size.width, bounds.size.height)),
            most: axis.of(handle.max_offset()),
            offset: -axis.of(handle.offset()),
        }
    }

    /// Whether something is out of sight. Less than a point is rounding.
    fn scrolls(self) -> bool {
        self.most >= 1.
    }

    /// Where the thumb is on a track of this length, and how long it is. `None` where
    /// all fits.
    fn thumb(self, track: f32) -> Option<(f32, f32)> {
        if !self.scrolls() || track <= SHORTEST {
            return None;
        }
        let length = (track * self.view / (self.view + self.most)).max(SHORTEST);
        let start = (track - length) * (self.offset / self.most).clamp(0., 1.);
        Some((start, length))
    }

    /// How far it scrolls for its thumb to be at `start`.
    fn at(self, start: f32, track: f32) -> f32 {
        let length = self.thumb(track).map_or(track, |(_, length)| length);
        self.within(start / (track - length).max(1.) * self.most)
    }

    fn within(self, offset: f32) -> f32 {
        offset.clamp(0., self.most.max(0.))
    }

    fn page(self) -> f32 {
        (self.view - OVERLAP).max(LINE)
    }

    /// Where a key scrolls to. `None` for one that scrolls nothing.
    fn after(self, key: &str, shift: bool, space: bool) -> Option<f32> {
        let by = match key {
            "space" if !space => return None,
            "space" if shift => -self.page(),
            "space" => self.page(),
            _ if shift => return None,
            "up" => -LINE,
            "down" => LINE,
            "pageup" => -self.page(),
            "pagedown" => self.page(),
            "home" => return Some(0.),
            "end" => return Some(self.within(self.most)),
            _ => return None,
        };
        Some(self.within(self.offset + by))
    }

    fn scroll(self, handle: &ScrollHandle, offset: f32) {
        let mut at = handle.offset();
        match self.axis {
            Axis::Down => at.y = px(-offset),
            Axis::Across => at.x = px(-offset),
        }
        handle.set_offset(at);
    }
}

/// One bar as it is in this frame.
struct Bar {
    axis: Axis,
    hitbox: Hitbox,
    /// Where the track begins and how long it is.
    begin: f32,
    track: f32,
    start: f32,
    length: f32,
}

impl Bar {
    fn new(
        axis: Axis,
        area: Bounds<Pixels>,
        handle: &ScrollHandle,
        window: &mut Window,
    ) -> Option<Self> {
        let other = match axis {
            Axis::Down => Axis::Across,
            Axis::Across => Axis::Down,
        };
        let long = axis.of(point(area.size.width, area.size.height));
        // The corner is nobody's where there are two.
        let corner = if Along::of(handle, other).scrolls() {
            GUTTER
        } else {
            0.
        };
        let (margin, gutter) = (2., px(GUTTER));
        let track = long - corner - 2. * margin;
        let (start, length) = Along::of(handle, axis).thumb(track)?;
        let place = match axis {
            Axis::Down => Bounds::new(
                point(area.right() - gutter, area.top()),
                size(gutter, area.size.height - px(corner)),
            ),
            Axis::Across => Bounds::new(
                point(area.left(), area.bottom() - gutter),
                size(area.size.width - px(corner), gutter),
            ),
        };
        Some(Self {
            axis,
            // The wheel goes on to the content.
            hitbox: window.insert_hitbox(place, HitboxBehavior::BlockMouseExceptScroll),
            begin: axis.of(area.origin) + margin,
            track,
            start,
            length,
        })
    }

    fn thumb(&self, thickness: f32) -> Bounds<Pixels> {
        let place = self.hitbox.bounds;
        let (begin, length) = (px(self.begin + self.start), px(self.length));
        let (thick, aside) = (px(thickness), px((GUTTER - thickness) / 2.));
        match self.axis {
            Axis::Down => Bounds::new(point(place.left() + aside, begin), size(thick, length)),
            Axis::Across => Bounds::new(point(begin, place.top() + aside), size(length, thick)),
        }
    }
}

/// Draws the bars over the content, which is laid out by then.
fn bars(state: Entity<State>, handle: ScrollHandle, colors: Colors) -> impl IntoElement {
    let from = handle.clone();
    let seen = state.clone();
    canvas(
        move |area, window, cx| {
            make_room(&seen, &from, cx);
            [Axis::Down, Axis::Across]
                .into_iter()
                .filter_map(|axis| Bar::new(axis, area, &from, window))
                .collect::<Vec<_>>()
        },
        move |_, bars, window, cx| {
            for bar in bars {
                draw(&bar, &state, colors, window, cx);
                listen(bar, &state, &handle, window);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// Notes whether there is a bar across, for the next frame.
fn make_room(state: &Entity<State>, handle: &ScrollHandle, cx: &mut App) {
    let across = Along::of(handle, Axis::Across).scrolls();
    if across == state.read(cx).across {
        return;
    }
    let (state, handle) = (state.clone(), handle.clone());
    cx.defer(move |cx| {
        let down = Along::of(&handle, Axis::Down);
        if across && down.scrolls() && down.offset >= down.most {
            // Who is at the end stays there: a log goes by that to follow it.
            down.scroll(&handle, down.offset + GUTTER);
        }
        state.update(cx, |state, cx| {
            state.across = across;
            cx.notify();
        });
    });
}

fn draw(bar: &Bar, state: &Entity<State>, colors: Colors, window: &mut Window, cx: &App) {
    let State { drag, over, .. } = state.read(cx);
    let held = drag.map_or(*over, |(axis, _)| Some(axis)) == Some(bar.axis);
    let (thickness, shade) = if held { (THICK, 0.9) } else { (THICKNESS, 0.5) };
    let thumb = fill(bar.thumb(thickness), colors.muted.opacity(shade));
    window.paint_quad(thumb.corner_radii(px(thickness / 2.)));
    window.set_cursor_style(CursorStyle::Arrow, &bar.hitbox);
}

fn listen(bar: Bar, state: &Entity<State>, handle: &ScrollHandle, window: &mut Window) {
    let Bar {
        axis,
        hitbox,
        begin,
        track,
        start,
        length,
    } = bar;
    window.on_mouse_event({
        let (state, handle, hitbox) = (state.clone(), handle.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            let on_thumb = axis.of(event.position) - begin - start;
            if (0. ..length).contains(&on_thumb) {
                state.update(cx, |state, _| state.drag = Some((axis, on_thumb)));
            } else {
                let along = Along::of(&handle, axis);
                let page = along.page().copysign(on_thumb);
                along.scroll(&handle, along.within(along.offset + page));
            }
            state.update(cx, |_, cx| cx.notify());
            // What is under it is not pressed, and the keys stay where they are.
            window.prevent_default();
            cx.stop_propagation();
        }
    });
    window.on_mouse_event({
        let (state, handle) = (state.clone(), handle.clone());
        move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let State { drag, over, .. } = *state.read(cx);
            match drag {
                Some((dragged, on_thumb)) if dragged == axis => {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let along = Along::of(&handle, axis);
                        let start = axis.of(event.position) - begin - on_thumb;
                        along.scroll(&handle, along.at(start, track));
                        cx.stop_propagation();
                    } else {
                        // It was let go outside of the window.
                        state.update(cx, |state, _| state.drag = None);
                    }
                    state.update(cx, |_, cx| cx.notify());
                }
                _ => {
                    let now = hitbox.is_hovered(window);
                    if now != (over == Some(axis)) {
                        state.update(cx, |state, cx| {
                            state.over = now.then_some(axis);
                            cx.notify();
                        });
                    }
                }
            }
        }
    });
    window.on_mouse_event({
        let state = state.clone();
        move |_: &MouseUpEvent, phase, _, cx| {
            let dragged = state
                .read(cx)
                .drag
                .is_some_and(|(dragged, _)| dragged == axis);
            if phase == DispatchPhase::Capture && dragged {
                state.update(cx, |state, cx| {
                    state.drag = None;
                    cx.notify();
                });
                // Not a click on what is under it.
                cx.stop_propagation();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn along(view: f32, most: f32, offset: f32) -> Along {
        Along {
            axis: Axis::Down,
            view,
            most,
            offset,
        }
    }

    #[test]
    fn a_thumb_only_where_something_is_hidden() {
        assert_eq!(along(500., 0., 0.).thumb(500.), None);
        assert_eq!(along(500., 0.4, 0.).thumb(500.), None);
        // Half of it shows: half a track.
        assert_eq!(along(500., 500., 0.).thumb(500.), Some((0., 250.)));
        assert_eq!(along(500., 500., 500.).thumb(500.), Some((250., 250.)));
        // No room for a thumb.
        assert_eq!(along(20., 500., 0.).thumb(20.), None);
    }

    #[test]
    fn a_thumb_of_a_long_list_can_still_be_taken() {
        let all = along(500., 1_000_000., 1_000_000.);
        assert_eq!(all.thumb(500.), Some((500. - SHORTEST, SHORTEST)));
    }

    #[test]
    fn dragging_goes_where_the_thumb_is() {
        let list = along(500., 1500., 300.);
        let (start, length) = list.thumb(500.).unwrap();
        assert!((list.at(start, 500.) - 300.).abs() < 0.01);
        assert_eq!(list.at(500. - length, 500.), 1500.);
        // The pointer may go on beyond both ends.
        assert_eq!(list.at(-80., 500.), 0.);
        assert_eq!(list.at(900., 500.), 1500.);
    }

    #[test]
    fn keys_scroll_and_stop_at_the_ends() {
        let page = along(500., 1000., 100.);
        let after = |key| page.after(key, false, true);
        assert_eq!(after("down"), Some(140.));
        assert_eq!(after("up"), Some(60.));
        assert_eq!(after("pagedown"), Some(560.));
        assert_eq!(after("pageup"), Some(0.));
        assert_eq!(after("home"), Some(0.));
        assert_eq!(after("end"), Some(1000.));
        assert_eq!(
            along(500., 1000., 990.).after("down", false, true),
            Some(1000.)
        );
        assert_eq!(after("a"), None);
        assert_eq!(after("enter"), None);
    }

    #[test]
    fn space_is_a_page_only_where_nothing_else_takes_it() {
        let page = along(500., 1000., 600.);
        assert_eq!(page.after("space", false, true), Some(1000.));
        assert_eq!(page.after("space", true, true), Some(140.));
        assert_eq!(page.after("space", false, false), None);
        assert_eq!(page.after("down", true, true), None);
    }

    /// A page twice as high as its window, whose handle the tests look at.
    struct Shown {
        handle: ScrollHandle,
        item: usize,
        own: bool,
    }

    impl gpui::Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let content = div().w(px(300.)).h(px(1000.));
            let content = content.debug_selector(|| "content".into());
            let page = page(("page", self.item), "Page", content);
            let page = if self.own {
                page
            } else {
                page.with(&self.handle)
            };
            div().w(px(400.)).h(px(500.)).child(page)
        }
    }

    fn show(cx: &mut gpui::TestAppContext) -> (ScrollHandle, &mut gpui::VisualTestContext) {
        cx.update(|cx| cx.set_global(Colors::of(gpui::WindowAppearance::Dark)));
        let handle = ScrollHandle::new();
        let shown = Shown {
            handle: handle.clone(),
            item: 0,
            own: false,
        };
        let (_, cx) = cx.add_window_view(|_, _| shown);
        cx.run_until_parked();
        (handle, cx)
    }

    fn offset(handle: &ScrollHandle) -> f32 {
        Along::of(handle, Axis::Down).offset
    }

    #[gpui::test]
    fn a_bar_is_dragged_and_let_go(cx: &mut gpui::TestAppContext) {
        let (handle, cx) = show(cx);
        let none = gpui::Modifiers::default();
        let at = |y: f32| point(px(393.), px(y));
        cx.simulate_mouse_down(at(20.), MouseButton::Left, none);
        cx.simulate_mouse_move(at(120.), MouseButton::Left, none);
        let there = offset(&handle);
        assert!((190. ..215.).contains(&there), "{there}");
        // Beside the bar it still holds, and beyond the window it ends.
        cx.simulate_mouse_move(point(px(100.), px(2000.)), MouseButton::Left, none);
        assert_eq!(offset(&handle), Along::of(&handle, Axis::Down).most);
        cx.simulate_mouse_up(at(490.), MouseButton::Left, none);
        cx.simulate_mouse_move(at(20.), None, none);
        assert_eq!(offset(&handle), Along::of(&handle, Axis::Down).most);
    }

    #[gpui::test]
    fn a_click_beside_the_thumb_is_a_page(cx: &mut gpui::TestAppContext) {
        let (handle, cx) = show(cx);
        let page = Along::of(&handle, Axis::Down).page();
        let none = gpui::Modifiers::default();
        cx.simulate_click(point(px(393.), px(480.)), none);
        assert_eq!(offset(&handle), page);
        cx.simulate_click(point(px(393.), px(5.)), none);
        assert_eq!(offset(&handle), 0.);
        // Next to the bar is the page's.
        cx.simulate_click(point(px(380.), px(480.)), none);
        assert_eq!(offset(&handle), 0.);
    }

    #[gpui::test]
    fn the_keys_scroll_a_page_that_was_clicked(cx: &mut gpui::TestAppContext) {
        let (handle, cx) = show(cx);
        cx.simulate_keystrokes("down");
        assert_eq!(offset(&handle), 0.);
        cx.simulate_click(point(px(50.), px(50.)), gpui::Modifiers::default());
        cx.simulate_keystrokes("down down");
        assert_eq!(offset(&handle), 2. * LINE);
        cx.simulate_keystrokes("space");
        let along = Along::of(&handle, Axis::Down);
        assert_eq!(along.offset, along.within(2. * LINE + along.page()));
        cx.simulate_keystrokes("shift-space home");
        assert_eq!(offset(&handle), 0.);
        cx.simulate_keystrokes("end");
        assert_eq!(offset(&handle), along.most);
        cx.simulate_keystrokes("cmd-up");
        assert_eq!(offset(&handle), along.most);
    }

    /// Lines longer and more than what fits, as in logs.
    struct Text(UniformListScrollHandle);

    impl gpui::Render for Text {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let line = SharedString::from("a long line ".repeat(60));
            let lines = std::sync::Arc::new(vec![line; 200]);
            let text = crate::pane::lines(lines, &self.0);
            div().w(px(400.)).h(px(300.)).child(text)
        }
    }

    #[gpui::test]
    fn lines_scroll_in_both_directions(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(Colors::of(gpui::WindowAppearance::Dark)));
        let scroll = UniformListScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| Text(scroll.clone()));
        cx.run_until_parked();
        let handle = base(&scroll);
        let (none, left) = (gpui::Modifiers::default(), MouseButton::Left);
        cx.simulate_mouse_down(point(px(10.), px(293.)), left, none);
        cx.simulate_mouse_move(point(px(900.), px(293.)), left, none);
        cx.simulate_mouse_up(point(px(900.), px(293.)), left, none);
        let across = Along::of(&handle, Axis::Across);
        assert!(across.most > 0.);
        assert_eq!(across.offset, across.most);
        assert_eq!(offset(&handle), 0.);
        cx.simulate_click(point(px(393.), px(200.)), none);
        assert_eq!(offset(&handle), Along::of(&handle, Axis::Down).page());
        // The list goes by the same offset as its bars.
        cx.simulate_click(point(px(50.), px(50.)), none);
        cx.simulate_keystrokes("end");
        assert_eq!(scroll.is_scrolled_to_end(), Some(true));
        assert_eq!(Along::of(&handle, Axis::Across).offset, across.most);
    }

    /// A log whose lines come while it shows.
    struct Growing {
        scroll: UniformListScrollHandle,
        lines: Vec<SharedString>,
    }

    impl gpui::Render for Growing {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let text = crate::pane::lines(std::sync::Arc::new(self.lines.clone()), &self.scroll);
            div().w(px(400.)).h(px(300.)).child(text)
        }
    }

    #[gpui::test]
    fn no_line_is_under_the_bar_across(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(Colors::of(gpui::WindowAppearance::Dark)));
        let scroll = UniformListScrollHandle::new();
        let (view, cx) = cx.add_window_view(|_, _| Growing {
            scroll: scroll.clone(),
            lines: vec!["short".into(); 200],
        });
        cx.run_until_parked();
        let handle = base(&scroll);
        let whole = handle.bounds().size.height;
        cx.simulate_click(point(px(50.), px(50.)), gpui::Modifiers::default());
        cx.simulate_keystrokes("end");
        view.update(cx, |view, cx| {
            view.lines.push("a long line ".repeat(60).into());
            cx.notify();
        });
        scroll.scroll_to_bottom();
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
        }
        assert!(Along::of(&handle, Axis::Across).scrolls());
        assert_eq!(handle.bounds().size.height, whole - px(GUTTER));
        // It still is where a log follows its end.
        assert_eq!(scroll.is_scrolled_to_end(), Some(true));
    }

    #[test]
    fn as_little_as_shows_the_whole_part() {
        let view = (100., 300.);
        assert_eq!(out_of_sight(view, (100., 132.)), 0.);
        assert_eq!(out_of_sight(view, (268., 300.)), 0.);
        assert_eq!(out_of_sight(view, (280., 312.)), 20.);
        assert_eq!(out_of_sight(view, (90., 122.)), -18.);
    }

    /// A page of rows, one of which has to show.
    struct Rows {
        handle: ScrollHandle,
        wanted: Rc<Cell<bool>>,
        chosen: usize,
    }

    impl gpui::Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let rows = (0..20).map(|at| {
                let chosen = at == self.chosen;
                let row = div().relative().h(px(32.));
                row.when(chosen, |row| {
                    row.debug_selector(|| "chosen".into())
                        .child(in_sight(&self.handle, &self.wanted))
                })
            });
            let page = page("rows", "Rows", div().children(rows)).with(&self.handle);
            div().w(px(200.)).h(px(300.)).child(page)
        }
    }

    #[gpui::test]
    fn the_chosen_row_comes_into_sight(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(Colors::of(gpui::WindowAppearance::Dark)));
        let handle = ScrollHandle::new();
        let wanted = Rc::new(Cell::new(true));
        let rows = Rows {
            handle: handle.clone(),
            wanted: wanted.clone(),
            chosen: 19,
        };
        let (view, cx) = cx.add_window_view(|_, _| rows);
        let shows = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, _| window.refresh());
            }
            let (row, view) = (cx.debug_bounds("chosen").unwrap(), handle.bounds());
            row.top() >= view.top() && row.bottom() <= view.bottom()
        };
        assert!(shows(cx));
        // Only when it is asked for: the user may scroll on.
        to_top(&handle);
        assert!(!shows(cx));
        wanted.set(true);
        assert!(shows(cx));
        view.update(cx, |view, cx| {
            view.chosen = 0;
            cx.notify();
        });
        wanted.set(true);
        assert!(shows(cx));
    }

    /// A page of twenty buttons, longer than its place.
    struct Buttons(ScrollHandle);

    impl gpui::Render for Buttons {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let colors = Colors::get(cx);
            let buttons = (0..20).map(|at| {
                let button = crate::widgets::button(at, format!("Button {at}"), colors);
                button.debug_selector(move || format!("button {at}"))
            });
            let page = page("buttons", "Buttons", div().p_4().children(buttons)).with(&self.0);
            div()
                .w(px(200.))
                .h(px(200.))
                .on_key_down(|event, window, cx| match event.keystroke.key.as_str() {
                    "tab" if event.keystroke.modifiers.shift => window.focus_prev(cx),
                    "tab" => window.focus_next(cx),
                    _ => {}
                })
                .child(page)
        }
    }

    #[gpui::test]
    fn what_a_key_gives_the_keyboard_to_comes_into_sight(cx: &mut gpui::TestAppContext) {
        const NAMES: [&str; 3] = ["button 0", "button 10", "button 19"];
        cx.update(|cx| cx.set_global(Colors::of(gpui::WindowAppearance::Dark)));
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| Buttons(handle.clone()));
        let shows = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, _| window.refresh());
            }
            let view = handle.bounds();
            NAMES.map(|name| {
                let button = cx.debug_bounds(name).unwrap();
                button.top() >= view.top() && button.bottom() <= view.bottom()
            })
        };
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        // The page has it first, and then each button.
        cx.simulate_keystrokes("tab");
        assert_eq!(shows(cx), [true, false, false]);
        for _ in 0..10 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        assert_eq!(shows(cx), [false, true, false]);
        // Who scrolls away is left there.
        to_top(&handle);
        assert_eq!(shows(cx), [true, false, false]);
        for _ in 0..9 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        assert_eq!(shows(cx), [false, false, true]);
        for _ in 0..19 {
            cx.simulate_keystrokes("shift-tab");
            cx.run_until_parked();
        }
        assert_eq!(shows(cx), [true, false, false]);
    }

    #[gpui::test]
    fn another_item_starts_at_the_top(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(Colors::of(gpui::WindowAppearance::Dark)));
        let (view, cx) = cx.add_window_view(|_, _| Shown {
            handle: ScrollHandle::new(),
            item: 1,
            own: true,
        });
        let top = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            f32::from(cx.debug_bounds("content").unwrap().top())
        };
        let start = top(cx);
        cx.simulate_click(point(px(393.), px(480.)), gpui::Modifiers::default());
        assert!(top(cx) < start);
        view.update(cx, |view, cx| {
            view.item = 2;
            cx.notify();
        });
        assert_eq!(top(cx), start);
    }
}
