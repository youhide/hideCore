//! The table every list is drawn with: a header that sorts, rows of one
//! height drawn only where they show, and a selection moved with the
//! keyboard.

use gpui::{
    App, ClickEvent, Div, FocusHandle, FontWeight, KeyDownEvent, Pixels, Point, Role, SharedString,
    Stateful, UniformListScrollHandle, Window, div, point, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::theme::Colors;
use crate::widgets::pressable;

pub const ROW_HEIGHT: f32 = 40.;

/// How wide a column is: a share of what the fixed ones leave, or pixels.
#[derive(Clone, Copy)]
pub enum Width {
    Share,
    Fixed(f32),
}

/// A cell of a column. Text too long for it ends in an ellipsis.
pub fn cell(width: Width) -> Div {
    match width {
        Width::Share => div().flex_1().min_w_0(),
        Width::Fixed(width) => div().flex_none().w(px(width)),
    }
    .pr_3()
    .truncate()
}

/// A column's title, which orders the table by it when pressed. `sorted` is
/// whether it does now, and whether from the last to the first.
pub fn header(
    title: &'static str,
    width: Width,
    sorted: Option<bool>,
    colors: Colors,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let label = match sorted {
        None => format!("Sort by {title}"),
        Some(false) => format!("{title}, sorted. Reverse the order"),
        Some(true) => format!("{title}, sorted in reverse. Restore the order"),
    };
    cell(width).child(
        pressable(title, label, colors)
            .role(Role::ColumnHeader)
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .ml(px(-5.))
            .rounded_sm()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if sorted.is_some() {
                colors.text
            } else {
                colors.muted
            })
            .on_click(press)
            .child(title)
            .children(sorted.map(|descending| {
                let glyph = if descending {
                    Icon::ArrowDown
                } else {
                    Icon::ArrowUp
                };
                icon(glyph, px(10.), colors.text)
            })),
    )
}

/// The line the headers sit on.
pub fn header_row(colors: Colors) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(30.))
        .px_3()
        .border_b_1()
        .border_color(colors.border)
}

/// One row, to be filled with cells.
pub fn row(
    index: usize,
    count: usize,
    label: impl Into<SharedString>,
    selected: bool,
    colors: Colors,
) -> Stateful<Div> {
    let row = div()
        .id(index)
        .role(Role::Row)
        .aria_label(label)
        .aria_position_in_set(index + 1)
        .aria_size_of_set(count)
        .aria_selected(selected)
        .group("row")
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_3()
        .text_sm()
        .cursor_pointer()
        .border_b_1()
        .border_color(colors.border.opacity(0.5));
    if selected {
        row.aria_active_descendant().bg(colors.accent.opacity(0.18))
    } else {
        row.hover(|row| row.bg(colors.card))
    }
}

/// The place of the rows: one stop for Tab, in which the arrows move.
pub fn body(
    id: &'static str,
    label: &'static str,
    count: usize,
    focus: &FocusHandle,
    colors: Colors,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Table)
        .aria_label(label)
        .aria_row_count(count)
        .track_focus(focus)
        .flex_1()
        .min_h_0()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |body| body.border_color(colors.accent))
}

/// The row a key moves to, from `selected`. `None` for a key that moves
/// nothing.
pub fn moved(event: &KeyDownEvent, selected: Option<usize>, count: usize) -> Option<usize> {
    if event.keystroke.modifiers.modified() {
        return None;
    }
    target(event.keystroke.key.as_str(), selected, count)
}

fn target(key: &str, selected: Option<usize>, count: usize) -> Option<usize> {
    const PAGE: usize = 10;
    let last = count.checked_sub(1)?;
    Some(match (key, selected) {
        ("down" | "pagedown" | "home", None) => 0,
        ("up" | "pageup" | "end", None) => last,
        ("down", Some(now)) => (now + 1).min(last),
        ("up", Some(now)) => now.saturating_sub(1),
        ("pagedown", Some(now)) => (now + PAGE).min(last),
        ("pageup", Some(now)) => now.saturating_sub(PAGE),
        ("home", _) => 0,
        ("end", _) => last,
        _ => return None,
    })
}

/// The left end of a row's lower edge, in the window: where what a key asks of the row
/// opens. It stays inside the table.
pub fn under(scroll: &UniformListScrollHandle, index: usize) -> Point<Pixels> {
    let table = &scroll.0.borrow().base_handle;
    let (bounds, scrolled) = (table.bounds(), table.offset().y);
    let edge = bounds.top() + scrolled + px((index + 1) as f32 * ROW_HEIGHT);
    let edge = edge.min(bounds.bottom()).max(bounds.top());
    point(bounds.left(), edge)
}

/// Brings a row into view.
pub fn reveal(scroll: &UniformListScrollHandle, index: usize) {
    scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_stay_inside_the_table() {
        assert_eq!(target("down", None, 3), Some(0));
        assert_eq!(target("up", None, 3), Some(2));
        assert_eq!(target("down", Some(2), 3), Some(2));
        assert_eq!(target("up", Some(0), 3), Some(0));
        assert_eq!(target("pagedown", Some(1), 30), Some(11));
        assert_eq!(target("end", Some(1), 30), Some(29));
        assert_eq!(target("down", None, 0), None);
        assert_eq!(target("x", Some(1), 3), None);
    }
}
