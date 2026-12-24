//! The menu under the right button: what can be done to what was pressed.
//!
//! It takes the keyboard while it is open, stays inside the window, and gives way on
//! Escape, on a press outside it, or once something is chosen. An entry that is off
//! says why.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    Anchor, App, Bounds, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, KeyBinding, MouseButton, Pixels, Point, Render, Role, ScrollHandle, SharedString,
    Subscription, Window, actions, anchored, canvas, deferred, div, point, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::theme::Colors;

const KEY_CONTEXT: &str = "Menu";

/// A long name goes on in a second line from here.
const WIDEST: f32 = 380.;

/// What stays free between it and the window's edge.
const MARGIN: f32 = 8.;

/// How much is left of an entry that is off.
const OFF: f32 = 0.45;

actions!(
    menu,
    [
        /// Highlights the next entry.
        Next,
        /// Highlights the previous entry.
        Previous,
        /// Highlights the first entry.
        First,
        /// Highlights the last entry.
        Last,
        /// Goes into the highlighted menu.
        Enter,
        /// Goes back to the menu this one is in.
        Back,
        /// Does what the highlighted entry says.
        Choose,
        /// Closes the menu.
        Dismiss
    ]
);

/// Bindings rather than a key listener: the window binds the same keys, and a
/// binding wins over a listener however deep the listener is.
pub fn bind_keys(cx: &mut App) {
    let menu = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", Next, menu),
        KeyBinding::new("up", Previous, menu),
        KeyBinding::new("right", Enter, menu),
        KeyBinding::new("left", Back, menu),
        KeyBinding::new("home", First, menu),
        KeyBinding::new("end", Last, menu),
        KeyBinding::new("enter", Choose, menu),
        KeyBinding::new("space", Choose, menu),
        KeyBinding::new("escape", Dismiss, menu),
        KeyBinding::new("tab", Dismiss, menu),
        KeyBinding::new("shift-tab", Dismiss, menu),
    ]);
}

type OnChoose = Rc<dyn Fn(&mut Window, &mut App)>;

/// One line of a [`Menu`].
#[derive(Clone)]
#[must_use]
pub struct MenuItem {
    label: SharedString,
    icon: Option<Icon>,
    /// The keys that do the same.
    keys: Option<SharedString>,
    danger: bool,
    /// Why it cannot be chosen now.
    off: Option<SharedString>,
    does: Does,
}

#[derive(Clone)]
enum Does {
    Act(OnChoose),
    /// Opens a menu of its own beside it.
    Open(Rc<[Entry]>),
}

#[derive(Clone)]
pub enum Entry {
    Item(MenuItem),
    /// A line between two groups.
    Rule,
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        on_choose: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self::of(label.into(), Does::Act(Rc::new(on_choose)))
    }

    pub fn submenu(label: impl Into<SharedString>, entries: Vec<Entry>) -> Self {
        Self::of(label.into(), Does::Open(entries.into()))
    }

    fn of(label: SharedString, does: Does) -> Self {
        Self {
            label,
            icon: None,
            keys: None,
            danger: false,
            off: None,
            does,
        }
    }

    pub fn icon(mut self, icon: Option<Icon>) -> Self {
        self.icon = icon;
        self
    }

    pub fn keys(mut self, keys: Option<&'static str>) -> Self {
        self.keys = keys.map(SharedString::from);
        self
    }

    /// Marks an action that loses something.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Off if there is a reason for it, which is then beside it.
    pub fn off(mut self, why: Option<SharedString>) -> Self {
        self.off = why;
        self
    }
}

/// An open menu. Drop the entity to close it; it emits [`DismissEvent`] when it wants
/// to be.
pub struct Menu {
    entries: Rc<[Entry]>,
    /// The highlighted entry. Nothing until the keyboard or the pointer picks.
    selected: Option<usize>,
    focus: FocusHandle,
    place: Place,
    chosen: bool,
    /// The menu open beside one of the entries, and which entry that is.
    child: Option<(usize, Entity<Menu>, Subscription)>,
    /// Where the entries were drawn that open one.
    rows: Rows,
    scroll: ScrollHandle,
    /// Whether the pointer is over it.
    hovered: bool,
    /// Whether it closed because of a press outside it.
    outside: bool,
    _left: Option<Subscription>,
}

type Rows = Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>;

/// Where it hangs from.
enum Place {
    At(Point<Pixels>),
    /// The entry of another menu, which it is inside of.
    Beside(usize, Rows),
}

impl EventEmitter<DismissEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Menu {
    /// Opens one at a point of the window, with the keyboard. `keys` is whether they
    /// opened it: its first entry is highlighted then.
    pub fn open(
        entries: Vec<Entry>,
        at: Point<Pixels>,
        keys: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let mut menu = Self::new(entries.into(), Place::At(at), cx);
            window.focus(&menu.focus, cx);
            // Something else took the keyboard, or it is no longer drawn.
            let left = cx.on_focus_out(&menu.focus, window, |_, _, _, cx| cx.emit(DismissEvent));
            menu._left = Some(left);
            if keys {
                menu.step(true, cx);
            }
            menu
        })
    }

    /// What it offers, in order.
    #[cfg(test)]
    pub fn labels(&self) -> Vec<String> {
        let items = self.entries.iter().filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.label.to_string()),
            Entry::Rule => None,
        });
        items.collect()
    }

    fn new(entries: Rc<[Entry]>, place: Place, cx: &mut Context<Self>) -> Self {
        Self {
            entries,
            selected: None,
            focus: cx.focus_handle(),
            place,
            chosen: false,
            child: None,
            rows: Rows::default(),
            scroll: ScrollHandle::new(),
            hovered: false,
            outside: false,
            _left: None,
        }
    }

    fn item(&self, index: usize) -> Option<&MenuItem> {
        match self.entries.get(index)? {
            Entry::Item(item) => Some(item),
            Entry::Rule => None,
        }
    }

    fn can_choose(&self, index: usize) -> bool {
        self.item(index).is_some_and(|item| item.off.is_none())
    }

    /// Opens the menu at `index` beside it, or closes the one that is open.
    fn beside(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.child.as_ref().is_some_and(|(at, ..)| *at == index) {
            return;
        }
        self.child = None;
        cx.notify();
        let Some(Does::Open(entries)) = self
            .item(index)
            .filter(|item| item.off.is_none())
            .map(|item| item.does.clone())
        else {
            return;
        };
        let place = Place::Beside(index, self.rows.clone());
        let child = cx.new(|cx| Self::new(entries, place, cx));
        let closed = cx.subscribe_in(
            &child,
            window,
            |this, child, _: &DismissEvent, window, cx| {
                let child = child.read(cx);
                if child.chosen || (child.outside && !this.hovered) {
                    this.chosen = child.chosen;
                    this.outside = child.outside;
                    cx.emit(DismissEvent);
                } else if !child.outside {
                    this.child = None;
                    // Now, and not once it is seen to be gone: the next key may be
                    // here before that.
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
            },
        );
        self.child = Some((index, child, closed));
    }

    /// Takes the keyboard into the menu beside the highlighted entry.
    fn enter(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.beside(index, window, cx);
        if let Some((_, child, _)) = &self.child {
            child.update(cx, |child, cx| {
                window.focus(&child.focus, cx);
                child.selected = None;
                child.step(true, cx);
            });
        }
    }

    fn highlight(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // The arrows go on from where the pointer is.
        window.focus(&self.focus, cx);
        if self.selected != Some(index) {
            self.selected = Some(index);
            cx.notify();
        }
        self.beside(index, window, cx);
    }

    /// Moves the highlight to the next entry that can be chosen, wrapping.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let mut order: Vec<usize> = match (self.selected, forward) {
            (Some(at), true) => (at + 1..count).chain(0..=at).collect(),
            (Some(at), false) => (at..count).chain(0..at).collect(),
            (None, _) => (0..count).collect(),
        };
        if !forward {
            order.reverse();
        }
        if let Some(next) = order.into_iter().find(|index| self.can_choose(*index)) {
            self.selected = Some(next);
            self.child = None;
            self.scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_choose(index) {
            return;
        }
        match self.item(index).map(|item| item.does.clone()) {
            Some(Does::Open(_)) => self.enter(index, window, cx),
            Some(Does::Act(act)) => {
                self.chosen = true;
                cx.emit(DismissEvent);
                // After this update, so that it is free to touch whatever owns the menu,
                // and to give the keyboard to what it opens.
                window.defer(cx, move |window, cx| act(window, cx));
            }
            None => {}
        }
    }

    fn render_item(
        &self,
        index: usize,
        item: &MenuItem,
        icons: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let off = item.off.is_some();
        let marked = self.selected == Some(index);
        let opens = matches!(item.does, Does::Open(_));
        let child = self.child.as_ref().filter(|(at, ..)| *at == index);
        let ink = if item.danger { colors.bad } else { colors.text };
        let glyph = icons.then(|| {
            let color = if item.danger { ink } else { colors.muted };
            let glyph = item.icon.map(|glyph| icon(glyph, px(14.), color));
            let place = div().w(px(14.)).flex_none().children(glyph);
            place.when(off, |place| place.opacity(OFF))
        });
        // Why it is off is not faded with the rest: it is what somebody needs then.
        let side = item.off.clone().or(item.keys.clone()).map(|side| {
            div()
                .flex_none()
                .pl_4()
                .text_xs()
                .whitespace_nowrap()
                .text_color(if off { colors.text } else { colors.muted })
                .child(side)
        });
        div()
            .id(("menu-item", index))
            .debug_selector(|| format!("menu: {}", item.label))
            .role(Role::MenuItem)
            .aria_label(item.label.clone())
            .when_some(item.off.clone(), |row, why| {
                row.aria_description(why)
                    .a11y_synthetic_children(|node| node.parent_node().set_disabled())
            })
            .when(opens, |row| row.aria_expanded(child.is_some()))
            // A submenu that is open has the keyboard, and what is marked in it.
            .when(marked && child.is_none(), |row| {
                row.aria_active_descendant()
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_2p5()
            .min_h(px(28.))
            .py_0p5()
            .px_2p5()
            .rounded_md()
            .text_sm()
            .text_color(ink)
            .when(marked, |row| row.bg(colors.hover))
            .when(!off, |row| {
                row.cursor_pointer()
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        this.highlight(index, window, cx);
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(index, window, cx);
                    }))
            })
            .children(glyph)
            // Two lines rather than a name that is cut: what tells two entries apart can
            // be at its end.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(off, |label| label.opacity(OFF))
                    .child(item.label.clone()),
            )
            .children(side)
            .when(opens, |row| {
                let rows = self.rows.clone();
                let keep = move |bounds, _: &mut Window, _: &mut App| {
                    rows.borrow_mut().insert(index, bounds);
                };
                row.child(icon(Icon::ChevronRight, px(12.), colors.muted))
                    .child(canvas(keep, |_, (), _, _| {}).absolute().inset_0())
                    .children(child.map(|(_, child, _)| child.clone()))
            })
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let entries = self.entries.clone();
        // Where none has an icon there is no room to keep for one.
        let icons = entries
            .iter()
            .any(|entry| matches!(entry, Entry::Item(item) if item.icon.is_some()));
        let rows: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| match entry {
                Entry::Item(item) => self.render_item(index, item, icons, cx).into_any_element(),
                Entry::Rule => div()
                    .flex_none()
                    .h(px(1.))
                    .my_1()
                    .mx_2()
                    .bg(colors.border)
                    .into_any_element(),
            })
            .collect();
        let highest = window.viewport_size().height - px(4. * MARGIN);
        let panel = div()
            .id("menu")
            .debug_selector(|| "menu".into())
            .role(Role::Menu)
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| {
                this.selected = None;
                this.step(true, cx);
            }))
            .on_action(cx.listener(|this, _: &Last, _, cx| {
                this.selected = None;
                this.step(false, cx);
            }))
            .on_action(cx.listener(|this, _: &Choose, window, cx| {
                if let Some(index) = this.selected {
                    this.choose(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Enter, window, cx| {
                let opens = |item: &MenuItem| matches!(item.does, Does::Open(_));
                if let Some(index) = this.selected
                    && this.item(index).is_some_and(opens)
                {
                    this.enter(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Back, _, cx| {
                if matches!(this.place, Place::Beside(..)) {
                    cx.emit(DismissEvent);
                }
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(DismissEvent)))
            .on_hover(cx.listener(|this, over: &bool, _, _| this.hovered = *over))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                // The one beside it is asked, and knows whether it was pressed.
                if this.child.is_none() {
                    this.outside = true;
                    cx.emit(DismissEvent);
                }
            }))
            // A press on the menu is not a press on what lies under it.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .occlude()
            .flex()
            .flex_col()
            .min_w(px(200.))
            .max_w(px(WIDEST))
            .max_h(highest)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.window)
            .text_color(colors.text)
            .shadow_lg()
            .children(rows);
        let place = anchored()
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(MARGIN))
            .map(|place| match &self.place {
                Place::At(at) => place.position(*at),
                // Its first entry is level with this one.
                Place::Beside(index, rows) => {
                    let row = rows.borrow().get(index).copied().unwrap_or_default();
                    place
                        .attach(row, Anchor::TopRight)
                        .offset(point(px(2.), px(-5.)))
                }
            });
        deferred(place.child(panel)).priority(1)
    }
}
