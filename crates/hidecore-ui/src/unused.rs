//! *Delete Unused…*: what nothing uses, as Docker has it now, with the space it takes.
//! Nothing is deleted before the user has seen it here and said so, and data under a
//! name of the user's only if they chose it.

use std::collections::BTreeSet;

use gpui::{
    ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, IntoElement, PromptButton,
    PromptLevel, Render, Role, SharedString, Task, UniformListScrollHandle, Window, accesskit, div,
    prelude::*, px, uniform_list,
};
use hidecore_client::show::Size;
use hidecore_client::unused::{self, Unused, What};

use crate::engine;
use crate::form::{self, FormEvent};
use crate::icons::{Icon, icon};
use crate::list::{count, names};
use crate::scroll_bar;
use crate::store::Store;
use crate::theme::Colors;
use crate::volume_snapshots;
use crate::widgets::{button, danger_button, pressable};
use crate::work::Job;

/// What a page says about what nothing uses there.
pub struct Leftovers {
    pub what: What,
    /// What makes them unused.
    pub about: &'static str,
}

pub struct UnusedPane {
    store: Entity<Store>,
    /// The page's items, in lower case and plural.
    name: &'static str,
    of: &'static Leftovers,
    /// What deleting them loses.
    lost: String,
    found: Option<Result<Vec<Unused>, SharedString>>,
    /// Those to delete, by ID.
    chosen: BTreeSet<String>,
    scroll: UniformListScrollHandle,
    _reading: Task<()>,
}

impl EventEmitter<FormEvent> for UnusedPane {}

impl UnusedPane {
    pub fn new(
        store: Entity<Store>,
        name: &'static str,
        of: &'static Leftovers,
        lost: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let found = store
            .read(cx)
            .docker(move |engine| unused::find(engine, of.what));
        let reading = cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this: &mut Self, cx| this.show(found, cx));
        });
        Self {
            store,
            name,
            of,
            lost,
            found: None,
            chosen: BTreeSet::new(),
            scroll: UniformListScrollHandle::new(),
            _reading: reading,
        }
    }

    fn show(&mut self, found: std::io::Result<Vec<Unused>>, cx: &mut Context<Self>) {
        if let Ok(found) = &found {
            let plain = found.iter().filter(|one| !one.precious);
            self.chosen = plain.map(|one| one.id.clone()).collect();
        }
        self.found = Some(found.map_err(|error| error.to_string().into()));
        cx.notify();
    }

    #[cfg(test)]
    pub fn show_for_a_test(&mut self, found: Vec<Unused>, cx: &mut Context<Self>) {
        self.show(Ok(found), cx);
    }

    fn all(&self) -> &[Unused] {
        match &self.found {
            Some(Ok(found)) => found,
            _ => &[],
        }
    }

    fn chosen(&self) -> Vec<Unused> {
        let all = self.all().iter();
        all.filter(|one| self.chosen.contains(&one.id))
            .cloned()
            .collect()
    }

    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.chosen.remove(id) {
            self.chosen.insert(id.to_owned());
        }
        cx.notify();
    }

    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        self.chosen = if self.chosen.len() == self.all().len() {
            BTreeSet::new()
        } else {
            self.all().iter().map(|one| one.id.clone()).collect()
        };
        cx.notify();
    }

    /// Deletes what was chosen. What has data under a name is asked for once more.
    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.chosen();
        let precious = chosen.iter().filter(|one| one.precious);
        let precious: Vec<_> = precious.map(|one| one.name.as_str()).collect();
        if chosen.is_empty() {
            return;
        }
        if precious.is_empty() {
            return self.begin(chosen, cx);
        }
        let store = self.store.read(cx);
        let question = format!("Delete {} with their data?", count(self.name, chosen.len()));
        let (question, yes) = (store.on_it(&question), store.on_it("Delete"));
        let kept = (self.of.what == What::Volumes)
            .then(|| volume_snapshots::they_stay(precious.iter().copied(), store.snapshot()))
            .flatten();
        let kept = kept.map(|kept| format!(" {kept}")).unwrap_or_default();
        let lost = format!("{}. {}{kept}", names(&precious), self.lost);
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&lost),
            &[PromptButton::ok(yes), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.begin(chosen, cx));
            }
        })
        .detach();
    }

    fn begin(&mut self, chosen: Vec<Unused>, cx: &mut Context<Self>) {
        let all = count(self.name, chosen.len());
        let what = self.of.what;
        let job = Job::docker(
            format!("Deleting {all}"),
            "delete all that was chosen",
            move |engine, worker| unused::delete(engine, what, &chosen, worker),
        );
        let work = self
            .store
            .update(cx, |store, cx| store.begin(self.name, job, cx));
        cx.emit(FormEvent::Began(work));
    }

    fn render_one(&self, one: &Unused, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let chosen = self.chosen.contains(&one.id);
        let size = one.size.map(|size| Size(size).to_string());
        let size = size.unwrap_or_default();
        let id = one.id.clone();
        let toggled = if chosen {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        };
        let mark = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded_sm()
            .border_1()
            .map(|mark| {
                if chosen {
                    mark.bg(colors.accent)
                        .border_color(colors.accent)
                        .child(icon(Icon::Check, px(12.), colors.on_accent))
                } else {
                    mark.border_color(colors.muted)
                }
            });
        let label = format!("{} {size}", one.name);
        pressable(SharedString::from(id.clone()), label, colors)
            .debug_selector(|| format!("unused: {}", one.name))
            .role(Role::CheckBox)
            .aria_toggled(toggled)
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .h(px(32.))
            .rounded_md()
            .text_sm()
            .hover(|row| row.bg(colors.hover))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(&id, cx)))
            .child(mark)
            .child(div().flex_1().min_w_0().truncate().child(one.name.clone()))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(colors.muted)
                    .child(size),
            )
    }

    fn render_found(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let all = self.chosen.len() == self.all().len();
        let every = button("every", if all { "None" } else { "All" }, colors)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_all(cx)));
        // What they leave behind when they go.
        let names = self.all().iter().map(|one| one.name.as_str());
        let kept = (self.of.what == What::Volumes)
            .then(|| volume_snapshots::they_stay(names, self.store.read(cx).snapshot()))
            .flatten();
        let word = |text: &str| {
            let text = text.to_owned();
            div().text_xs().text_color(colors.muted).child(text)
        };
        let head = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_2()
            .px_4()
            .pt_4()
            .pb_2()
            .child(word(self.of.about))
            .child(word(&self.lost))
            .children(kept.map(|kept| word(&kept)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(space(&self.chosen())),
                    )
                    .child(every),
            );
        let rows = uniform_list(
            "unused-rows",
            self.all().len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let shown = range.filter_map(|at| this.all().get(at));
                shown.map(|one| this.render_one(one, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .px_2()
        .pb_2();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(head)
            .child(scroll_bar::list("unused", "Unused", &self.scroll, rows).without_keys())
    }
}

/// How much comes back with them.
fn space(chosen: &[Unused]) -> String {
    let sizes = || chosen.iter().filter_map(|one| one.size);
    let sum = Size(sizes().sum());
    if chosen.is_empty() {
        "Nothing is chosen".to_owned()
    } else if sizes().count() == 0 {
        // What a network is made of takes none.
        "They take no space".to_owned()
    } else if sizes().count() < chosen.len() || chosen.iter().any(|one| one.shares) {
        format!("At least {sum} comes back")
    } else {
        format!("{sum} comes back")
    }
}

impl Render for UnusedPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let instead = match &self.found {
            None => Some(engine::waiting("Asking Docker", "", colors)),
            Some(Err(problem)) => {
                let message = engine::message("Docker did not say", problem.clone(), colors);
                Some(message.into_any_element())
            }
            Some(Ok(found)) if found.is_empty() => {
                let text = format!("There are no unused {}.", self.name);
                let message = engine::message("Nothing to delete", text, colors);
                Some(message.into_any_element())
            }
            Some(Ok(_)) => None,
        };
        let content = match instead {
            Some(instead) => form::Content::Whole(instead),
            None => form::Content::Whole(self.render_found(cx).into_any_element()),
        };
        let foot = (!self.chosen.is_empty()).then(|| {
            let label = format!("Delete {}", count(self.name, self.chosen.len()));
            let label = self.store.read(cx).on_it(&label);
            let delete = cx.listener(|this, _: &ClickEvent, window, cx| this.delete(window, cx));
            div().child(danger_button("delete-unused", label, colors).on_click(delete))
        });
        let title = self.store.read(cx).on_it(&format!("Unused {}", self.name));
        form::frame(title.into(), None, content, foot, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_space_is_said_as_far_as_it_is_known() {
        let one = |size, shares| Unused {
            size,
            shares,
            ..Unused::default()
        };
        assert_eq!(space(&[]), "Nothing is chosen");
        assert_eq!(space(&[one(None, false)]), "They take no space");
        let known = [one(Some(1_000_000), false), one(Some(0), false)];
        assert_eq!(space(&known), "1.0 MB comes back");
        for part in [one(None, false), one(Some(0), true)] {
            let some = [one(Some(1_000_000), false), part];
            assert_eq!(space(&some), "At least 1.0 MB comes back");
        }
    }
}
