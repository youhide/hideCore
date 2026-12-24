//! What is beside a list, in a part of its width: the chosen item up close, the form that
//! makes one, what nothing uses, or work that takes time. What of it goes on out of sight
//! has a [`Line`] in the window.

use super::*;
use crate::form::AnyForm;

/// What has a part of the width.
pub(super) enum Beside<K: Kind> {
    /// The chosen item, up close.
    Item {
        pane: Entity<K::Pane>,
        _events: Subscription,
    },
    Form,
    /// About one item, from its menu.
    Edit {
        form: Entity<AnyForm>,
        _events: Subscription,
    },
    /// What nothing uses, before it is deleted.
    Unused {
        pane: Entity<UnusedPane>,
        _events: Subscription,
    },
    /// Work of this page, under way or over.
    Work {
        work: Entity<Work>,
        _events: Subscription,
    },
}

/// Something that goes on, or went wrong, out of sight.
pub struct Line {
    pub text: String,
    pub tone: Tone,
    pub of: Away,
}

pub type Dismiss = Rc<dyn Fn(&mut App)>;

#[derive(Clone)]
pub enum Away {
    Form,
    /// What could not be done to items, which the list itself says.
    Problem,
    Work(Entity<Work>),
}

impl<K: Kind> List<K> {
    /// What is open beside the list, for the window to put there. An item only while
    /// there is a list to show.
    pub fn pane(&self, cx: &gpui::App) -> Option<AnyView> {
        match self.beside.as_ref()? {
            Beside::Item { pane, .. } => self.instead(cx).is_none().then(|| pane.clone().into()),
            Beside::Form => self.form.as_ref().map(|(form, _)| form.clone().into()),
            Beside::Edit { form, .. } => Some(form.clone().into()),
            Beside::Unused { pane, .. } => Some(pane.clone().into()),
            Beside::Work { work, .. } => Some(work.clone().into()),
        }
    }

    /// Shows an item at the tab of this title.
    pub(super) fn look(
        &mut self,
        id: &str,
        tab: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(id.to_owned(), window, cx);
        if let Some(Beside::Item { pane, .. }) = &self.beside {
            pane.update(cx, |pane, cx| pane.look(tab, cx));
        }
    }

    /// Shows the form that makes an item, or how the one it makes goes, and returns it to
    /// be filled in by who asked.
    pub fn make(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<K::Form> {
        let form = match &self.form {
            Some((form, _)) => form.clone(),
            None => {
                let store = self.store.clone();
                let form = cx.new(|cx| K::Form::new(store, window, cx));
                let events = shown::subscribe(&form, cx, Self::form_asked);
                let news = cx.observe(&form, |_, _, cx| cx.notify());
                self.form = Some((form.clone(), [events, news]));
                form
            }
        };
        self.put_beside(Some(Beside::Form), cx);
        form.update(cx, |form, cx| form.focus(window, cx));
        form
    }

    /// Puts something beside the list that is no item, or nothing.
    pub(super) fn put_beside(&mut self, what: Option<Beside<K>>, cx: &mut Context<Self>) {
        self.chosen.clear();
        self.beside = what;
        self.open = None;
        cx.notify();
    }

    pub(super) fn form_asked(
        &mut self,
        form: &Entity<K::Form>,
        event: &FormEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An item may have been opened meanwhile.
        let in_its_place = matches!(self.beside, Some(Beside::Item { .. }));
        match event {
            FormEvent::Failed if in_its_place => return cx.notify(),
            FormEvent::Failed => return self.put_beside(Some(Beside::Form), cx),
            // What is being made goes on, and + shows it again.
            FormEvent::Close if form.read(cx).making().is_some() => {}
            FormEvent::Began(work) => {
                self.form = None;
                if !in_its_place {
                    self.show_work(work.clone(), cx);
                }
                return cx.notify();
            }
            FormEvent::Close | FormEvent::Made(_) => self.form = None,
        }
        if in_its_place {
            return cx.notify();
        }
        self.put_beside(None, cx);
        if self.on_screen {
            window.focus(&self.focus, cx);
            if let FormEvent::Made(id) = event {
                self.awaited = Some(id.clone());
                self.open_awaited(cx);
            }
        }
    }

    /// Opens what was made, if it is in the list by now.
    pub(super) fn open_awaited(&mut self, cx: &mut Context<Self>) {
        let is_there = |id: &String| K::get(self.store.read(cx).snapshot(), id).is_some();
        if let Some(id) = self.awaited.take_if(|id| is_there(id)) {
            let this = cx.weak_entity();
            shown::in_window(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.select(id, window, cx));
            });
        }
    }

    /// Shows a form about an item, in the place of what is beside the list.
    pub(super) fn show_edit(&mut self, form: Entity<AnyForm>, cx: &mut Context<Self>) {
        let events = shown::subscribe(&form, cx, Self::edit_asked);
        self.put_beside(
            Some(Beside::Edit {
                form,
                _events: events,
            }),
            cx,
        );
    }

    fn edit_asked(
        &mut self,
        form: &Entity<AnyForm>,
        event: &FormEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What it asked for may end after something else took its place.
        let shows = matches!(&self.beside, Some(Beside::Edit { form: own, .. }) if own == form);
        match event {
            _ if !shows => {}
            FormEvent::Failed => {}
            FormEvent::Began(work) => self.show_work(work.clone(), cx),
            FormEvent::Close | FormEvent::Made(_) => {
                self.put_beside(None, cx);
                if self.on_screen {
                    window.focus(&self.focus, cx);
                    if let FormEvent::Made(id) = event {
                        self.awaited = Some(id.clone());
                        self.open_awaited(cx);
                    }
                }
            }
        }
    }

    /// Asks Docker what nothing uses, and shows it.
    pub(super) fn show_unused(&mut self, cx: &mut Context<Self>) {
        let Some(of) = K::UNUSED else {
            return;
        };
        let store = self.store.clone();
        let lost = K::lost(Verb::Delete, &[]);
        let pane = cx.new(|cx| UnusedPane::new(store, K::NAME, of, lost, cx));
        let events = shown::subscribe(&pane, cx, Self::unused_asked);
        self.put_beside(
            Some(Beside::Unused {
                pane,
                _events: events,
            }),
            cx,
        );
    }

    pub(super) fn unused_asked(
        &mut self,
        _: &Entity<UnusedPane>,
        event: &FormEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FormEvent::Began(work) => self.show_work(work.clone(), cx),
            _ => {
                self.put_beside(None, cx);
                window.focus(&self.focus, cx);
            }
        }
    }

    /// Shows how work of this page goes, or went.
    pub fn show_work(&mut self, work: Entity<Work>, cx: &mut Context<Self>) {
        let events = shown::subscribe(&work, cx, Self::work_asked);
        self.put_beside(
            Some(Beside::Work {
                work,
                _events: events,
            }),
            cx,
        );
    }

    pub(super) fn work_asked(
        &mut self,
        work: &Entity<Work>,
        event: &WorkEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let WorkEvent::Close = event;
        // Why it failed was in sight.
        work.update(cx, |work, cx| work.dismiss(cx));
        self.put_beside(None, cx);
        window.focus(&self.focus, cx);
    }

    /// What goes on or went wrong while it is out of sight, each in a line.
    pub(super) fn lines(&self, cx: &gpui::App) -> Vec<Line> {
        let beside = self.beside.as_ref().filter(|_| self.on_screen);
        let form = self.form.as_ref();
        let form = form.filter(|_| !matches!(beside, Some(Beside::Form)));
        let form = form.and_then(|(form, _)| Some((form.read(cx).line()?, Away::Form)));
        let in_sight = match beside {
            Some(Beside::Work { work, .. }) => Some(work),
            _ => None,
        };
        let works = self.store.read(cx).works(K::NAME);
        let works = works.filter(|work| in_sight != Some(*work));
        let works =
            works.filter_map(|work| Some((work.read(cx).line()?, Away::Work(work.clone()))));
        // The user turns away from another computer for good, and may never see it there.
        let is_told = self.on_screen || !self.is_far(cx);
        let problem = self.problem.as_ref().filter(|_| !is_told);
        let problem = problem.map(|problem| ((problem.to_string(), Tone::Failed), Away::Problem));
        form.into_iter()
            .chain(problem)
            .chain(works)
            .map(|((text, tone), of)| Line { text, tone, of })
            .collect()
    }
}

/// What the window asks of a list, whatever is in it.
pub trait Page {
    /// The list, and what is open beside it.
    fn views(&self, cx: &App) -> (AnyView, Option<AnyView>);
    /// What its **+** says, if it can make one now.
    fn makes(&self, cx: &App) -> Option<&'static str>;
    fn make(&self, window: &mut Window, cx: &mut App);
    fn lines(&self, cx: &App) -> Vec<Line>;
    /// Has a line not told again, once it was read. `None` for one that is not over.
    fn dismiss(&self, line: &Line) -> Option<Dismiss>;
    /// Whether something is being done, or could not be, and was not read yet.
    fn has_news(&self, cx: &App) -> bool;
    /// Shows what a line is of.
    fn show(&self, away: Away, window: &mut Window, cx: &mut App);
    fn set_on_screen(&self, on_screen: bool, cx: &mut App);
    fn set_filter(&self, filter: &str, cx: &mut App);
}

impl<K: Kind> Page for Entity<List<K>> {
    fn views(&self, cx: &App) -> (AnyView, Option<AnyView>) {
        (self.clone().into(), self.read(cx).pane(cx))
    }

    fn makes(&self, cx: &App) -> Option<&'static str> {
        self.read(cx).can_make(cx).then_some(K::MAKES)
    }

    fn make(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |list, cx| {
            list.make(window, cx);
        });
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        self.read(cx).lines(cx)
    }

    fn dismiss(&self, line: &Line) -> Option<Dismiss> {
        match &line.of {
            _ if line.tone != Tone::Failed => None,
            Away::Form => None,
            Away::Problem => {
                let list = self.clone();
                Some(Rc::new(move |cx| {
                    list.update(cx, |list, cx| {
                        list.problem = None;
                        cx.notify();
                    });
                }))
            }
            Away::Work(work) => {
                let work = work.clone();
                Some(Rc::new(move |cx| {
                    work.update(cx, |work, cx| work.dismiss(cx));
                }))
            }
        }
    }

    fn has_news(&self, cx: &App) -> bool {
        let list = self.read(cx);
        list.begun > 0 || list.problem.is_some()
    }

    fn show(&self, away: Away, window: &mut Window, cx: &mut App) {
        match away {
            Away::Form => self.make(window, cx),
            Away::Problem => {}
            Away::Work(work) => self.update(cx, |list, cx| list.show_work(work, cx)),
        }
    }

    fn set_on_screen(&self, on_screen: bool, cx: &mut App) {
        self.update(cx, |list, cx| list.set_on_screen(on_screen, cx));
    }

    fn set_filter(&self, filter: &str, cx: &mut App) {
        self.update(cx, |list, cx| list.set_filter(filter, cx));
    }
}
