//! One container up close: what it is made of, its output as it comes, and
//! everything Docker says about it.

use std::sync::Arc;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FontWeight, IntoElement,
    ListHorizontalSizingBehavior, Render, Role, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use hidecore_client::live::{Logs, Watching};
use hidecore_client::model::{Container, Details, Usage};
use hidecore_client::show::{self, Size};
use hidecore_client::time::Time;
use hidecore_core::model::EngineState;

use crate::containers::Verb;
use crate::engine;
use crate::icons::Icon;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{button, caption, dot, icon_button, pressable};

const LINE_HEIGHT: f32 = 18.;

pub enum PaneEvent {
    Close,
    /// Something to do to the container the pane shows.
    Do(Verb),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Logs,
    Environment,
    Labels,
    Inspect,
}

impl Tab {
    const ALL: [Self; 5] = [
        Self::Overview,
        Self::Logs,
        Self::Environment,
        Self::Labels,
        Self::Inspect,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Logs => "Logs",
            Self::Environment => "Environment",
            Self::Labels => "Labels",
            Self::Inspect => "Inspect",
        }
    }
}

pub struct ContainerPane {
    store: Entity<Store>,
    id: String,
    /// As the list last had it: the details are read again when it changes.
    container: Option<Container>,
    tab: Tab,
    details: Option<Result<Arc<Details>, SharedString>>,
    /// The lines of [`Details::inspect`].
    inspect: Arc<Vec<SharedString>>,
    logs: Option<Logs>,
    /// How many lines the last frame had, to tell when there are more.
    log_count: usize,
    log_scroll: UniformListScrollHandle,
    inspect_scroll: UniformListScrollHandle,
    usage: Option<Usage>,
    watching: Option<(Watching, Task<()>)>,
    reading: Option<Task<()>>,
    _news: Subscription,
}

impl EventEmitter<PaneEvent> for ContainerPane {}

impl ContainerPane {
    pub fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        let mut pane = Self {
            store,
            id: String::new(),
            container: None,
            tab: Tab::Overview,
            details: None,
            inspect: Arc::default(),
            logs: None,
            log_count: 0,
            log_scroll: UniformListScrollHandle::new(),
            inspect_scroll: UniformListScrollHandle::new(),
            usage: None,
            watching: None,
            reading: None,
            _news: news,
        };
        pane.show(id, cx);
        pane
    }

    /// Shows another container, in the same tab.
    pub fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.id = id;
        self.container = None;
        self.details = None;
        self.inspect = Arc::default();
        self.logs = None;
        self.log_count = 0;
        self.usage = None;
        self.watching = None;
        self.refresh(cx);
        self.select(self.tab, cx);
    }

    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Logs && self.logs.is_none() {
            self.logs = self.store.read(cx).live().map(|live| live.logs(&self.id));
            self.log_scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot();
        let running = snapshot.engine == Some(EngineState::Running);
        let container = snapshot.container(&self.id).cloned();
        let up = container.as_ref().is_some_and(|one| one.state.is_up());
        let changed = container != self.container;
        self.container = container;
        if running && (changed || self.details.is_none()) && self.container.is_some() {
            self.read_details(cx);
        }
        if !(running && up) {
            self.watching = None;
            self.usage = None;
        } else if self.watching.is_none() {
            self.watch_usage(cx);
        }
        cx.notify();
    }

    fn read_details(&mut self, cx: &mut Context<Self>) {
        let (tell, told) = oneshot::channel();
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        live.details(&self.id, move |details| {
            let _ = tell.send(details);
        });
        // One reading at a time: a newer one takes the place of this one.
        self.reading = Some(cx.spawn(async move |this, cx| {
            let Ok(details) = told.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.details = Some(match details {
                    Ok(details) => {
                        let lines = details.inspect.lines();
                        this.inspect = Arc::new(
                            lines
                                .map(|line| SharedString::from(line.to_owned()))
                                .collect(),
                        );
                        Ok(Arc::new(details))
                    }
                    Err(error) => Err(error.to_string().into()),
                });
                cx.notify();
            });
        }));
    }

    fn watch_usage(&mut self, cx: &mut Context<Self>) {
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        let (tell, mut told) = mpsc::unbounded();
        let watching = live.usage(&self.id, move |usage| {
            let _ = tell.unbounded_send(usage);
        });
        let follow = cx.spawn(async move |this, cx| {
            while let Some(usage) = told.next().await {
                let updated = this.update(cx, |this: &mut Self, cx| {
                    this.usage = Some(usage);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        self.watching = Some((watching, follow));
    }

    fn render_header(
        &self,
        container: &Container,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let (state, mood) = show::state(container);
        let verbs = Verb::of(container.state).iter().chain(&[Verb::Delete]);
        let buttons: Vec<_> = verbs
            .map(|&verb| {
                let label = format!("{} {}", verb.name(), container.name);
                icon_button(verb.name(), verb.icon(), label, colors).on_click(cx.listener(
                    move |_, _: &ClickEvent, _, cx| {
                        cx.emit(PaneEvent::Do(verb));
                    },
                ))
            })
            .collect();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .id("container-name")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(container.name.clone())
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(container.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(colors.muted)
                            .child(dot(mood, colors))
                            .child(state)
                            .children(self.usage.map(|usage| {
                                format!("{:.1}% CPU · {}", usage.cpus * 100., Size(usage.memory))
                            })),
                    ),
            )
            .child(
                div().flex().flex_none().children(buttons).child(
                    icon_button("close", Icon::Close, "Close", colors).on_click(
                        cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(PaneEvent::Close)),
                    ),
                ),
            )
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let tabs = Tab::ALL.map(|tab| {
            let selected = tab == self.tab;
            pressable(tab.title(), tab.title(), colors)
                .role(Role::Tab)
                .aria_selected(selected)
                .px_2()
                .h(px(26.))
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .when(selected, |tab| {
                    tab.bg(colors.accent.opacity(0.18)).text_color(colors.text)
                })
                .when(!selected, |tab| {
                    tab.text_color(colors.muted)
                        .hover(|tab| tab.bg(colors.hover))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.select(tab, cx)))
                .child(tab.title())
        });
        div()
            .id("tabs")
            .role(Role::TabList)
            .aria_label("About the container")
            .flex()
            .flex_none()
            .gap_1()
            .px_3()
            .pb_2()
            .border_b_1()
            .border_color(colors.border)
            .children(tabs)
    }

    fn render_overview(&self, container: &Container, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let mut groups = Vec::new();
        if !container.ports.is_empty() {
            let ports = container.ports.iter().map(|port| {
                let text = show::port(port);
                match port.host.filter(|_| port.protocol == "tcp") {
                    Some(host) => {
                        let scheme = if matches!(port.container, 443 | 8443) {
                            "https"
                        } else {
                            "http"
                        };
                        let url = format!("{scheme}://localhost:{host}");
                        pressable(text.clone(), format!("Open {url}"), colors)
                            .role(Role::Link)
                            .rounded_sm()
                            .text_color(colors.accent)
                            .hover(|link| link.underline())
                            .on_click(move |_, _, cx| cx.open_url(&url))
                            .child(text)
                            .into_any_element()
                    }
                    None => div().child(text).into_any_element(),
                }
            });
            groups.push(
                group("Ports", colors).child(div().flex().flex_wrap().gap_4().children(ports)),
            );
        }
        let details = self
            .details
            .as_ref()
            .and_then(|details| details.as_ref().ok());
        if let Some(details) = details {
            if !details.mounts.is_empty() {
                let mounts = details.mounts.iter().map(|mount| {
                    let writable = if mount.writable { "" } else { ", read-only" };
                    pair(
                        mount.target.clone(),
                        format!("{} ({}{writable})", mount.source, mount.kind),
                        colors,
                    )
                });
                groups.push(group("Mounts", colors).children(mounts));
            }
            if !details.addresses.is_empty() {
                let networks = details
                    .addresses
                    .iter()
                    .map(|(name, address)| pair(name.clone(), address.clone(), colors));
                groups.push(group("Networks", colors).children(networks));
            }
        }
        let mut facts = vec![("Image", container.image.clone())];
        if let Some(project) = container.project() {
            let service = container.service().unwrap_or_default();
            facts.push(("Project", format!("{project}, service {service}")));
        }
        if let Some(details) = details {
            facts.push(("Command", details.command.clone()));
            facts.push(("Working folder", details.working_dir.clone()));
            facts.push(("Restart policy", details.restart_policy.clone()));
            facts.push(("Started", moment(&details.started)));
            if !container.state.is_up() {
                facts.push(("Ended", moment(&details.finished)));
            }
        }
        facts.push(("ID", container.id.chars().take(12).collect()));
        let facts = facts
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| pair(name, value, colors));
        groups.push(group("Container", colors).children(facts));
        self.scrolling("overview", groups)
    }

    fn render_pairs(
        &self,
        id: &'static str,
        pairs: Vec<(String, String)>,
        nothing: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::get(cx);
        if pairs.is_empty() {
            return engine::message(nothing, "", colors).into_any_element();
        }
        let rows = pairs
            .into_iter()
            .map(|(name, value)| pair(name, value, colors));
        self.scrolling(id, vec![div().flex().flex_col().gap_1p5().children(rows)])
    }

    fn scrolling(&self, id: &'static str, groups: Vec<gpui::Div>) -> AnyElement {
        div()
            .id(id)
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_5()
            .p_4()
            .children(groups)
            .into_any_element()
    }

    fn render_logs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let Some(logs) = &self.logs else {
            return div().into_any_element();
        };
        let (count, widest, problem, end) = {
            let lines = logs.lines();
            let widest = (0..lines.lines.len()).max_by_key(|&at| lines.lines[at].text.len());
            (
                lines.lines.len(),
                widest,
                lines.problem.clone(),
                lines.lines.len() + lines.dropped,
            )
        };
        if count == 0 {
            let text = problem.unwrap_or_default();
            return engine::message("No output yet", text, colors).into_any_element();
        }
        // New lines pull the view along, unless the user went up to read.
        if end != self.log_count {
            self.log_count = end;
            if self.log_scroll.is_scrolled_to_end().unwrap_or(true) {
                self.log_scroll.scroll_to_bottom();
            }
        }
        let list = uniform_list(
            "log-lines",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let colors = Colors::get(cx);
                let Some(logs) = &this.logs else {
                    return Vec::new();
                };
                let lines = logs.lines();
                range
                    .filter_map(|at| lines.lines.get(at))
                    .map(|line| {
                        code_line(line.text.clone())
                            .when(line.is_error, |row| row.text_color(colors.bad))
                    })
                    .collect()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .track_scroll(&self.log_scroll)
        .flex_1()
        .min_h_0()
        .py_2();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(list)
            .child(bar(colors).child(format!("{count} lines")).child(
                button("copy-logs", "Copy All", colors).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        let Some(logs) = &this.logs else {
                            return;
                        };
                        let mut text = String::new();
                        for line in &logs.lines().lines {
                            text.push_str(&line.text);
                            text.push('\n');
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    },
                )),
            ))
            .into_any_element()
    }

    fn render_inspect(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let lines = self.inspect.clone();
        let widest = (0..lines.len()).max_by_key(|&at| lines[at].len());
        let list = uniform_list("inspect-lines", lines.len(), move |range, _, _| {
            range
                .filter_map(|at| lines.get(at))
                .map(|line| code_line(line.clone()))
                .collect::<Vec<_>>()
        })
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .track_scroll(&self.inspect_scroll)
        .flex_1()
        .min_h_0()
        .py_2();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(list)
            .child(bar(colors).child("docker inspect").child(
                button("copy-inspect", "Copy All", colors).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        if let Some(Ok(details)) = &this.details {
                            let text = details.inspect.clone();
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    },
                )),
            ))
            .into_any_element()
    }
}

/// A line of code or output, as wide as it is.
fn code_line(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .px_4()
        .h(px(LINE_HEIGHT))
        .flex_none()
        .font_family(crate::MONOSPACE)
        .text_xs()
        .line_height(px(LINE_HEIGHT))
        .whitespace_nowrap()
        .child(text.into())
}

/// The line under a list of lines.
fn bar(colors: Colors) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .h(px(40.))
        .px_4()
        .border_t_1()
        .border_color(colors.border)
        .text_xs()
        .text_color(colors.muted)
}

fn group(title: &'static str, colors: Colors) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .text_sm()
        .child(caption(title, colors))
}

/// A name and its value, each wrapped where it must.
fn pair(
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    colors: Colors,
) -> gpui::Div {
    div()
        .flex()
        .gap_3()
        .text_xs()
        .child(
            div()
                .flex_none()
                .w(gpui::relative(0.34))
                .text_color(colors.muted)
                .child(name.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(crate::MONOSPACE)
                .child(value.into()),
        )
}

/// How long ago one of Docker's times was; empty for never.
fn moment(text: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_secs() as i64);
    Time::parse(text)
        .filter(|time| time.secs > 0)
        .map(|time| show::ago(time.secs, now))
        .unwrap_or_default()
}

impl Render for ContainerPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some(container) = self.container.clone() else {
            return div().size_full().into_any_element();
        };
        let details = match &self.details {
            Some(Ok(details)) => Some(details.clone()),
            _ => None,
        };
        let content = match (self.tab, details) {
            (Tab::Overview, _) => self.render_overview(&container, cx),
            (Tab::Logs, _) => self.render_logs(cx),
            (Tab::Labels, _) => {
                let labels = container.labels.clone().into_iter().collect();
                self.render_pairs("labels", labels, "It has no labels", cx)
            }
            (Tab::Environment, Some(details)) => {
                let environment = details.environment.clone();
                self.render_pairs("environment", environment, "Its environment is empty", cx)
            }
            (Tab::Inspect, Some(_)) => self.render_inspect(cx),
            (Tab::Environment | Tab::Inspect, None) => {
                let (title, text) = match &self.details {
                    Some(Err(error)) => ("Docker did not say", error.clone()),
                    _ => ("Asking Docker", "".into()),
                };
                engine::message(title, text, colors).into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_header(&container, cx))
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
