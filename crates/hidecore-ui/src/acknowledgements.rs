//! What hideCore carries from others, with their licenses: a list, and the
//! texts of the one that is open. It is `licenses.json`, which is made when
//! the app is packaged; a local build has none.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, ClickEvent, Context, EventEmitter, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, Render, Role, SharedString, Task, UniformListScrollHandle, Window, div,
    prelude::*, uniform_list,
};
use hidecore_core::licenses::{FILE, Licenses, Program};

use crate::engine;
use crate::icons::Icon;
use crate::pane;
use crate::scroll_bar;
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::widgets::{button, icon_button};

const COLUMNS: [(&str, Width); 4] = [
    ("Name", Width::Share),
    ("Version", Width::Fixed(170.)),
    ("License", Width::Fixed(230.)),
    ("Where", Width::Fixed(190.)),
];

/// This version's page, where the archive with the sources is that some
/// licenses ask for.
const SOURCES: &str = concat!(
    "https://github.com/youhide/hideCore/releases/tag/v",
    env!("CARGO_PKG_VERSION")
);

/// The page is left.
pub struct Closed;

pub struct Acknowledgements {
    /// `None` until it is read, and then what is wrong, or that there is none.
    licenses: Option<Result<Option<Arc<Licenses>>, SharedString>>,
    filter: String,
    /// What the filter leaves, as numbers of programs.
    found: Vec<usize>,
    /// The one the keys are at, among those.
    selected: Option<usize>,
    /// The program whose texts show, and their lines.
    open: Option<(usize, Arc<Vec<SharedString>>)>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    text_scroll: UniformListScrollHandle,
    _reading: Task<()>,
}

impl EventEmitter<Closed> for Acknowledgements {}

/// Breaks a line that is a whole paragraph, as many licenses have them.
fn wrapped(line: &str) -> Vec<SharedString> {
    const WIDEST: usize = 100;
    let line = line.replace('\t', "    ");
    if line.len() <= WIDEST {
        return vec![line.into()];
    }
    let mut lines = vec![String::new()];
    for word in line.split_inclusive(' ') {
        let last = lines.last_mut().expect("never empty");
        if !last.is_empty() && last.len() + word.trim_end().len() > WIDEST {
            lines.push(word.to_owned());
        } else {
            last.push_str(word);
        }
    }
    let lines = lines.into_iter();
    lines
        .map(|line| line.trim_end().to_owned().into())
        .collect()
}

/// In the app's resources, or in hideCore's folder on Linux. Beside the program
/// where there is neither.
fn file() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    let folder = program.parent()?;
    let app = folder.parent()?;
    let mut packaged = [app.join("Resources").join(FILE), app.join(FILE)].into_iter();
    let packaged = packaged.find(|file| file.exists());
    Some(packaged.unwrap_or_else(|| folder.join(FILE)))
}

impl Acknowledgements {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let read = cx.background_spawn(async {
            match file().map(|file| Licenses::read(&file)) {
                Some(Ok(licenses)) => Ok(licenses.map(Arc::new)),
                Some(Err(error)) => Err(SharedString::from(error.to_string())),
                None => Ok(None),
            }
        });
        Self {
            licenses: None,
            filter: String::new(),
            found: Vec::new(),
            selected: None,
            open: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            text_scroll: UniformListScrollHandle::new(),
            _reading: cx.spawn(async move |this, cx| {
                let licenses = read.await;
                let _ = this.update(cx, |this, cx| {
                    this.licenses = Some(licenses);
                    this.find(cx);
                });
            }),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_lowercase();
        self.open = None;
        self.find(cx);
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let matches = |program: &Program| {
            [&program.name, &program.license, program.part.title()]
                .iter()
                .any(|text| text.to_lowercase().contains(&self.filter))
        };
        self.found = self
            .licenses()
            .map(|licenses| {
                let programs = licenses.programs.iter().enumerate();
                let found = programs.filter(|(_, program)| matches(program));
                found.map(|(index, _)| index).collect()
            })
            .unwrap_or_default();
        self.selected = None;
        cx.notify();
    }

    fn licenses(&self) -> Option<&Arc<Licenses>> {
        self.licenses.as_ref()?.as_ref().ok()?.as_ref()
    }

    /// Shows the texts of the program in this row.
    fn open(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(&index) = self.found.get(row) else {
            return;
        };
        let Some(licenses) = self.licenses() else {
            return;
        };
        let mut lines = Vec::new();
        for (number, text) in licenses.programs[index].texts.iter().enumerate() {
            if number > 0 {
                lines.extend(["", "", ""].map(SharedString::from));
            }
            lines.extend(licenses.texts[*text].lines().flat_map(wrapped));
        }
        self.selected = Some(row);
        self.open = Some((index, Arc::new(lines)));
        self.text_scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    /// From a program to the list, and from the list out.
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_none() {
            cx.emit(Closed);
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let moved = table::moved(event, self.selected, self.found.len());
        match (event.keystroke.key.as_str(), moved) {
            ("escape" | "backspace" | "left", _) => self.back(cx),
            _ if self.open.is_some() => {
                if !scroll_bar::key_in_list(event, &self.text_scroll) {
                    return;
                }
                cx.notify();
            }
            ("enter" | "right", _) => match self.selected {
                Some(row) => self.open(row, cx),
                None => return,
            },
            (_, Some(row)) => {
                self.selected = Some(row);
                table::reveal(&self.scroll, row);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The way back, what this is, and where it comes from.
    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let program = self.open.as_ref().zip(self.licenses());
        let program = program.map(|((index, _), licenses)| licenses.programs[*index].clone());
        let (title, about) = match &program {
            Some(program) => (
                format!("{} {}", program.name, program.version),
                program.license.clone(),
            ),
            None => (
                "Acknowledgements".to_owned(),
                "hideCore stands on the work of others. Thank you.".to_owned(),
            ),
        };
        let label = if program.is_some() {
            "Back to the list"
        } else {
            "Back to the settings"
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                icon_button("back", Icon::Back, label, colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("acknowledgements-title")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(title.clone())
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(colors.muted)
                            .child(about),
                    ),
            )
            .children(program.map(|program| {
                let sources = program.sources.then(|| {
                    button("sources", "Sources", colors).on_click(|_, _, cx| cx.open_url(SOURCES))
                });
                let website = button("website", "Website", colors)
                    .on_click(move |_, _, cx| cx.open_url(&program.from));
                let buttons = div().flex().flex_none().gap_2();
                buttons.children(sources).child(website)
            }))
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let colors = Colors::get(cx);
        let program = &self.licenses()?.programs[*self.found.get(row)?];
        let texts = [
            &*program.name,
            &*program.version,
            &*program.license,
            program.part.title(),
        ]
        .map(|text| SharedString::from(text.to_owned()));
        let label = texts.join(", ");
        let selected = self.selected == Some(row);
        let cells = texts.into_iter().zip(COLUMNS).enumerate();
        let cells = cells.map(|(index, (text, (_, width)))| {
            table::cell(width)
                .truncate()
                .when(index > 0, |cell| cell.text_xs().text_color(colors.muted))
                .child(text)
        });
        Some(
            table::row(row, self.found.len(), label, selected, colors)
                .children(cells)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.open(row, cx);
                })),
        )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let count = self.found.len();
        let rows = uniform_list(
            "programs",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| this.row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let rows = scroll_bar::list("rows", "Rows", &self.scroll, rows).without_keys();
        let headers = COLUMNS.map(|(title, width)| {
            table::cell(width)
                .text_xs()
                .text_color(colors.muted)
                .child(title)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(table::header_row(colors).children(headers))
            .child(
                table::body("acknowledgements", "Programs", count, &self.focus, colors)
                    .on_key_down(cx.listener(Self::on_key))
                    .map(|body| match count {
                        0 => body.child(engine::message(
                            "Nothing found",
                            "No program matches the search.",
                            colors,
                        )),
                        _ => body.child(rows),
                    }),
            )
            .into_any_element()
    }
}

impl Render for Acknowledgements {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        // Without a list it has the keys itself: to go back.
        let held = |this: &Self| {
            div()
                .id("acknowledgements-text")
                .size_full()
                .track_focus(&this.focus)
                .on_key_down(cx.listener(Self::on_key))
        };
        let content = match (&self.licenses, &self.open) {
            (_, Some((_, lines))) => held(self)
                .child(pane::lines(lines.clone(), &self.text_scroll).without_keys())
                .into_any_element(),
            (None, _) => held(self).into_any_element(),
            (Some(Ok(Some(_))), None) => self.render_list(cx),
            (Some(Ok(None)), None) => held(self)
                .child(engine::message(
                    "Not in this build",
                    "The list is made when hideCore is packaged. A released version has it.",
                    colors,
                ))
                .into_any_element(),
            (Some(Err(error)), None) => held(self)
                .child(engine::message(
                    "Could not read the list",
                    error.clone(),
                    colors,
                ))
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_bar(cx))
            .child(div().flex_1().min_h_0().child(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paragraphs_are_broken_between_words() {
        assert_eq!(wrapped("a\tb"), ["a    b"]);
        assert_eq!(wrapped(""), [""]);
        let text = "word ".repeat(50);
        let lines = wrapped(&text);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| line.len() <= 100));
        assert_eq!(lines.join(" "), text.trim_end());
        assert_eq!(wrapped(&"x".repeat(300)).len(), 1);
    }
}
