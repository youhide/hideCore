//! The files of a volume, an image, a container or a machine, folder by folder, in its pane: read
//! only, with a copy of any of it to be saved on this machine (ADR 0020).

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{
    AnyElement, ClickEvent, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Render, Role,
    SharedString, Subscription, Task, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};
use hidecore_client::files::{Copied, Entry, FileKind, FilePath, Name, Place, Shown};
use hidecore_client::live::{Action, Copy, Copying};
use hidecore_client::show::{self, FileColumn as Column, Size};
use hidecore_core::model::EngineState;

use crate::engine;
use crate::icons::{Icon, icon};
use crate::pane::{self, bar, now};
use crate::scroll_bar;
use crate::store::Store;
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::widgets::{button, icon_button, late, pressable, problem_bar, spinner};

const COLUMNS: [(Column, &str, Width); 3] = [
    (Column::Name, "Name", Width::Share),
    (Column::Size, "Size", Width::Fixed(80.)),
    (Column::Modified, "Modified", Width::Fixed(110.)),
];

/// What is read at the place where the browser is.
enum Content {
    Folder(Vec<Entry>),
    File {
        shown: Shown,
        /// `None` for a file that is not text.
        lines: Option<Arc<Vec<SharedString>>>,
    },
}

pub struct Browser {
    store: Entity<Store>,
    place: Place,
    /// What a copy of all of it is called.
    name: String,
    path: FilePath,
    /// Whether a file is at the path, or a folder.
    is_file: bool,
    /// `None` while it is read for the first time.
    content: Option<Result<Content, SharedString>>,
    sort: (Column, bool),
    selected: Option<Name>,
    reading: Option<Task<()>>,
    saving: Option<Saving>,
    /// The copy that ended last, and where it is.
    saved: Option<(Copied, PathBuf)>,
    problem: Option<SharedString>,
    was_running: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _news: Subscription,
}

struct Saving {
    files: u64,
    bytes: u64,
    /// Dropped, it gives the copy up.
    _copying: Copying,
    _follow: Task<()>,
}

/// Where a file goes that the user saves, before they say where.
pub fn for_copies() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

impl Browser {
    pub fn new(store: Entity<Store>, place: Place, name: String, cx: &mut Context<Self>) -> Self {
        let mut browser = Self {
            was_running: running(&store, cx),
            _news: cx.observe(&store, Self::refresh),
            store,
            place,
            name,
            path: FilePath::new(),
            is_file: false,
            content: None,
            sort: (Column::Name, false),
            selected: None,
            reading: None,
            saving: None,
            saved: None,
            problem: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
        };
        browser.read(cx);
        browser
    }

    /// Reads again once the VM woke up, if there is nothing to show yet.
    fn refresh(&mut self, _: Entity<Store>, cx: &mut Context<Self>) {
        let running = running(&self.store, cx);
        let woke = running && !self.was_running;
        self.was_running = running;
        if woke && !matches!(self.content, Some(Ok(_))) {
            self.read(cx);
        }
        cx.notify();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if !self.path.is_empty() {
            let path = self.path[..self.path.len() - 1].to_vec();
            self.go(path, false, cx);
        }
    }

    /// Reads again what is shown.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.go(self.path.clone(), self.is_file, cx);
    }

    /// Goes to `path` once what is there was read. What cannot be read leaves
    /// the browser where it is.
    fn go(&mut self, path: FilePath, is_file: bool, cx: &mut Context<Self>) {
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        let (tell, told) = oneshot::channel();
        if is_file {
            live.file(&self.place, &path, move |shown| {
                let _ = tell.send(shown.map(|mut shown| {
                    let lines = shown.lines.take();
                    let is_text = lines.is_some();
                    let lines = lines.unwrap_or_default().into_iter();
                    Content::File {
                        shown,
                        lines: is_text.then(|| Arc::new(lines.map(SharedString::from).collect())),
                    }
                }));
            });
        } else {
            live.folder(&self.place, &path, move |entries| {
                let _ = tell.send(entries.map(Content::Folder));
            });
        }
        // A newer reading takes the place of this one.
        self.reading = Some(cx.spawn(async move |this, cx| {
            let Ok(content) = told.await else { return };
            let _ = this.update(cx, |this, cx| this.arrive(path, is_file, content, cx));
        }));
    }

    fn arrive(
        &mut self,
        path: FilePath,
        is_file: bool,
        content: io::Result<Content>,
        cx: &mut Context<Self>,
    ) {
        self.reading = None;
        match content {
            Ok(content) => {
                if path != self.path {
                    // On the way up, what was open is selected.
                    self.selected =
                        (self.path.starts_with(&path)).then(|| self.path[path.len()].clone());
                    self.scroll = UniformListScrollHandle::new();
                    self.saved = None;
                }
                (self.path, self.is_file) = (path, is_file);
                self.content = Some(Ok(content));
                self.problem = None;
            }
            Err(error) if path == self.path => {
                self.content = Some(Err(error.to_string().into()));
            }
            Err(error) => {
                let name = path.last().map(Name::to_string).unwrap_or_default();
                self.problem = Some(format!("Could not open {name}: {error}").into());
            }
        }
        self.sort(cx);
        self.reveal();
    }

    fn sort(&mut self, cx: &mut Context<Self>) {
        if let Some(Ok(Content::Folder(entries))) = &mut self.content {
            show::sort_files(entries, self.sort.0, self.sort.1);
        }
        cx.notify();
    }

    fn entries(&self) -> &[Entry] {
        match &self.content {
            Some(Ok(Content::Folder(entries))) => entries,
            _ => &[],
        }
    }

    fn index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.entries()
            .iter()
            .position(|entry| entry.name == *selected)
    }

    fn reveal(&self) {
        if let Some(index) = self.index() {
            table::reveal(&self.scroll, index);
        }
    }

    fn open(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.entries().get(index) else {
            return;
        };
        let (name, link) = (entry.name.clone(), entry.link.clone());
        match leads_to(entry) {
            Some(kind) => {
                let mut path = self.path.clone();
                path.push(name);
                self.go(path, kind == FileKind::File, cx);
            }
            _ => {
                self.problem = Some(match link {
                    Some(link) => format!("{name} points to {}, which is not here", link.to).into(),
                    None => format!("{name} is a FIFO, a socket or a device").into(),
                });
                self.selected = Some(name);
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (index, count) = (self.index(), self.entries().len());
        if let Some(index) = table::moved(event, index, count) {
            self.selected = Some(self.entries()[index].name.clone());
            self.reveal();
            cx.notify();
        } else if matches!(self.content, Some(Ok(Content::File { .. })))
            && scroll_bar::key_in_list(event, &self.scroll)
        {
            cx.notify();
        } else if !event.keystroke.modifiers.modified() {
            match (event.keystroke.key.as_str(), index) {
                ("enter" | "right", Some(index)) => self.open(index, cx),
                ("backspace" | "left", _) => self.up(cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// What a copy is made of: the selected, or where the browser is.
    fn target(&self) -> (FilePath, String) {
        let mut path = self.path.clone();
        path.extend(self.selected.clone());
        let name = path.last().map_or(self.name.clone(), Name::to_string);
        // An image's name has them, and no file's can.
        let name = name.replace(['/', ':'], "-");
        (path, name)
    }

    /// Asks where, and saves a copy there.
    fn save(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (path, name) = self.target();
        let picked = cx.prompt_for_new_path(&for_copies(), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match picked {
                Ok(Some(to)) => this.save_to(path, to, cx),
                Ok(None) => {}
                Err(error) => {
                    this.problem = Some(format!("Could not ask where: {error}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_to(&mut self, path: FilePath, to: PathBuf, cx: &mut Context<Self>) {
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        let (tell, mut told) = mpsc::unbounded();
        let copying = live.copy(&self.place, &path, to.clone(), move |copy| {
            let _ = tell.unbounded_send(copy);
        });
        let follow = cx.spawn(async move |this, cx| {
            while let Some(copy) = told.next().await {
                let updated = this.update(cx, |this: &mut Self, cx| {
                    match copy {
                        Copy::Going { files, bytes } => {
                            if let Some(saving) = &mut this.saving {
                                (saving.files, saving.bytes) = (files, bytes);
                            }
                        }
                        Copy::Ended(result) => {
                            this.saving = None;
                            match result {
                                Ok(copied) => this.saved = Some((copied, to.clone())),
                                Err(error) => {
                                    let text = format!("Could not save the copy: {error}");
                                    this.problem = Some(text.into());
                                }
                            }
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        (self.saved, self.problem) = (None, None);
        self.saving = Some(Saving {
            files: 0,
            bytes: 0,
            _copying: copying,
            _follow: follow,
        });
        cx.notify();
    }

    /// The way here, each folder of it a button.
    fn render_path(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let last = self.path.len();
        let crumbs: Vec<_> = (0..=last)
            .map(|depth| {
                let name = match depth {
                    0 => "/".to_owned(),
                    depth => self.path[depth - 1].to_string(),
                };
                let crumb = pressable(("crumb", depth), format!("Go to {name}"), colors)
                    .px_1()
                    .rounded_sm()
                    .text_xs()
                    .text_color(if depth == last {
                        colors.text
                    } else {
                        colors.muted
                    })
                    .hover(|crumb| crumb.bg(colors.hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if depth < this.path.len() {
                            this.go(this.path[..depth].to_vec(), false, cx);
                        }
                    }))
                    .child(name);
                div()
                    .flex()
                    .items_center()
                    .when(depth > 1, |part| {
                        part.child(div().text_xs().text_color(colors.muted).child("/"))
                    })
                    .child(crumb)
            })
            .collect();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .id("path")
                    .role(Role::Navigation)
                    .aria_label("Path")
                    .flex()
                    .flex_wrap()
                    .min_w_0()
                    .children(crumbs),
            )
            .child(
                icon_button("read-again", Icon::Restart, "Read again", colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.read(cx))),
            )
    }

    fn row(&self, index: usize, now: i64, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let entry = &self.entries()[index];
        let selected = self.selected.as_ref() == Some(&entry.name);
        let glyph = if entry.kind == FileKind::Link {
            Icon::Link
        } else if show::is_folder(entry) {
            Icon::Folder
        } else {
            Icon::File
        };
        let name = match &entry.link {
            Some(link) => format!("{} → {}", entry.name, link.to),
            None => entry.name.to_string(),
        };
        let size = match entry.kind {
            FileKind::File => Size(entry.size).to_string(),
            _ => String::new(),
        };
        // Builders that want the same image twice set every time to zero.
        let modified = match entry.modified {
            ..=0 => String::new(),
            modified => show::ago(modified, now),
        };
        let what = match (entry.kind, show::is_folder(entry)) {
            (_, true) => "folder",
            (FileKind::File, _) => "file",
            (FileKind::Link, _) => "symlink",
            _ => "special file",
        };
        let label = [name.as_str(), what, &size, &modified];
        let label = label.into_iter().filter(|part| !part.is_empty());
        let label = label.collect::<Vec<_>>().join(", ");
        let color = if show::is_folder(entry) {
            colors.accent
        } else {
            colors.muted
        };
        table::row(index, self.entries().len(), label, selected, colors)
            .h(px(30.))
            .child(
                table::cell(COLUMNS[0].2)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(glyph, px(14.), color))
                    .child(div().min_w_0().truncate().child(name)),
            )
            .children(
                [(size, COLUMNS[1].2), (modified, COLUMNS[2].2)].map(|(text, width)| {
                    table::cell(width)
                        .text_xs()
                        .text_color(colors.muted)
                        .child(text)
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.open(index, cx);
            }))
    }

    fn render_folder(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let count = self.entries().len();
        let headers = COLUMNS.map(|(column, title, width)| {
            let sorted = (self.sort.0 == column).then_some(self.sort.1);
            let press = cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.sort = (column, this.sort == (column, false));
                this.sort(cx);
            });
            table::header(title, width, sorted, colors, press)
        });
        let rows = uniform_list(
            "files",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let now = now();
                range
                    .filter(|index| *index < this.entries().len())
                    .map(|index| this.row(index, now, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let rows = scroll_bar::list("rows", "Rows", &self.scroll, rows).without_keys();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(table::header_row(colors).children(headers))
            .child(
                table::body("folder", "files", count, &self.focus, colors)
                    .on_key_down(cx.listener(Self::on_key))
                    .map(|body| match count {
                        0 => body.child(engine::message("Nothing in here", "", colors)),
                        _ => body.child(rows),
                    }),
            )
            .into_any_element()
    }

    /// The line at the foot: what there is, or how the copy goes.
    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let words = |text: String| {
            div()
                .id("files-status")
                .role(Role::Status)
                .aria_label(text.clone())
                .min_w_0()
                .truncate()
                .child(text)
        };
        let buttons = div().flex().flex_none().gap_2();
        let bar = bar(colors).gap_3();
        if let Some(saving) = &self.saving {
            let text = format!("Saving: {}", amount(saving.files, saving.bytes));
            let turning = spinner(px(14.), colors.accent);
            return bar.child(turning).child(words(text)).child(buttons.child(
                button("give-up", "Cancel", colors).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.saving = None;
                        cx.notify();
                    },
                )),
            ));
        }
        let save = button("save-copy", "Save a Copy…", colors).on_click(cx.listener(Self::save));
        if let Some((copied, to)) = &self.saved {
            let text = format!(
                "Saved {}{}",
                amount(copied.files, copied.bytes),
                left_out(copied)
            );
            let to = to.clone();
            let show =
                button("show-copy", "Show", colors).on_click(move |_, _, cx| cx.reveal_path(&to));
            return bar
                .child(words(text))
                .child(buttons.child(show).child(save));
        }
        let text = match &self.content {
            Some(Ok(Content::Folder(entries))) => match (&self.selected, entries.len()) {
                (Some(name), _) => name.to_string(),
                (None, 1) => "1 item".to_owned(),
                (None, count) => format!("{count} items"),
            },
            Some(Ok(Content::File { shown, .. })) => {
                let entry = &shown.entry;
                let cut = if shown.cut {
                    ", only its beginning here"
                } else {
                    ""
                };
                format!(
                    "{}{cut} · {:o} {}:{}",
                    Size(entry.size),
                    entry.mode,
                    entry.uid,
                    entry.gid
                )
            }
            _ => String::new(),
        };
        // The next folder or file comes, and the last one shows meanwhile.
        let reading = self.reading.is_some() && self.content.is_some();
        let reading = reading.then(|| late(div().child(spinner(px(14.), colors.accent))));
        let ready = match (self.index(), &self.content) {
            (Some(index), _) => leads_to(&self.entries()[index]).is_some(),
            (None, content) => matches!(content, Some(Ok(_))),
        };
        bar.child(words(text))
            .children(reading)
            .child(buttons.when(ready, |buttons| buttons.child(save)))
    }
}

/// Whether files can be read: also of a paused engine, which goes on for it.
fn running(store: &Entity<Store>, cx: &gpui::App) -> bool {
    let engine = store.read(cx).snapshot().engine;
    engine.is_some_and(EngineState::is_up)
}

/// The file or folder an entry is or points to. `None` when it is neither.
fn leads_to(entry: &Entry) -> Option<FileKind> {
    let kind = match &entry.link {
        Some(link) => link.leads_to,
        None => Some(entry.kind),
    };
    kind.filter(|kind| matches!(kind, FileKind::Folder | FileKind::File))
}

fn amount(files: u64, bytes: u64) -> String {
    let files = match files {
        1 => "1 file".to_owned(),
        files => format!("{files} files"),
    };
    format!("{files}, {}", Size(bytes))
}

/// What a copy lacks, by its first one.
fn left_out(copied: &Copied) -> String {
    match copied.left_out.as_slice() {
        [] => String::new(),
        [(path, why)] => format!(". Left out: {path} ({why})"),
        [(path, why), rest @ ..] => {
            format!(". Left out: {path} ({why}) and {} more", rest.len())
        }
    }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let running = running(&self.store, cx);
        let content = match &self.content {
            Some(Ok(Content::Folder(_))) => self.render_folder(cx),
            Some(Ok(Content::File { lines, .. })) => {
                let content = match lines {
                    Some(lines) => pane::lines(lines.clone(), &self.scroll)
                        .without_keys()
                        .into_any_element(),
                    None => engine::message("Not a text", "Save a copy to open it.", colors)
                        .into_any_element(),
                };
                // It has the keys of the folder it came from: back.
                div()
                    .id("file")
                    .size_full()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .child(content)
                    .into_any_element()
            }
            _ if self.store.read(cx).snapshot().engine == Some(EngineState::Starting) => {
                engine::waiting("Waking up", "", colors)
            }
            // Looking does not wake it: the user does.
            _ if !running => engine::message(
                "hideCore is asleep",
                "Its files can be seen while it runs.",
                colors,
            )
            .child(
                button("wake-files", "Wake It Now", colors)
                    .debug_selector(|| "wake-files".into())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let started = this.store.read(cx).act(Action::StartEngine);
                        cx.spawn(async move |this, cx| {
                            if let Err(error) = started.await {
                                let _ = this.update(cx, |this, cx| {
                                    this.problem = Some(error.to_string().into());
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    })),
            )
            .into_any_element(),
            Some(Err(error)) => {
                engine::message("Could not read it", error.clone(), colors).into_any_element()
            }
            None => engine::waiting("Reading the files", "", colors),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_path(cx))
            .children(self.problem.clone().map(|problem| {
                problem_bar(problem, colors).child(
                    icon_button("dismiss-files", Icon::Close, "Dismiss", colors).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.problem = None;
                            cx.notify();
                        }),
                    ),
                )
            }))
            .child(div().flex_1().min_h_0().child(content))
            .child(self.render_bar(cx))
    }
}
