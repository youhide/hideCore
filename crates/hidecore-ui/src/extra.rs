//! What the menu of an item has besides its [`Verb`]s: a [`Kind`](crate::list::Kind)
//! says it as plain values, and the list turns them into the lines of a menu.

use std::io;
use std::rc::Rc;

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, Render, SharedString, Window, prelude::*,
};
use hidecore_client::docker::Engine;

use crate::form::{AnyForm, FormEvent};
use crate::icons::Icon;
use crate::list::{ListEvent, Verb};
use crate::store::{Deed, Store};

/// One line of an item's menu.
#[derive(Clone)]
pub enum Extra {
    Item(Offer),
    /// A line between two groups.
    Rule,
}

impl From<Offer> for Extra {
    fn from(offer: Offer) -> Self {
        Self::Item(offer)
    }
}

/// Something the menu offers to do.
#[derive(Clone)]
#[must_use]
pub struct Offer {
    pub label: SharedString,
    pub icon: Option<Icon>,
    /// The keys that do the same.
    pub keys: Option<&'static str>,
    /// Why it cannot be done now.
    pub off: Option<SharedString>,
    /// Whether it loses something, for what no [`Verb`] says that of.
    pub losing: bool,
    /// Whether a form or something else that is opened is of use for another computer too: it
    /// touches no file, page or program of this one. What Docker is asked for always is.
    pub anywhere: bool,
    pub does: Does,
}

#[derive(Clone)]
pub enum Does {
    /// A verb that has no button in the row. The rest is as with one: the question
    /// before it, what is being done in the place of the state, and what went wrong.
    Verb(Verb),
    /// Asks the engine for something, and shows that as it does for a verb.
    Ask(Asked),
    /// Opens the item beside the list, at the tab of this title.
    Look(&'static str),
    /// Opens a form about the item beside the list, such as for another name. That of the
    /// page's **+** keeps what was typed in it.
    Edit(Edit),
    /// Tells the window, for what is in another section.
    Tell(ListEvent),
    /// Anything else: a form, a page in the browser, the clipboard.
    Call(Call),
    /// Opens a menu of its own.
    Open(Vec<Extra>),
}

type Call = Rc<dyn Fn(&Entity<Store>, &mut Window, &mut App)>;
pub type Edit = Rc<dyn Fn(&Entity<Store>, &mut Window, &mut App) -> Entity<AnyForm>>;

/// What of it is left for another computer, where nothing is of this one. Without a
/// connection to it, that is only what looks at what is known.
pub fn elsewhere(extras: Vec<Extra>, can_act: bool) -> Vec<Extra> {
    let left = extras.into_iter().filter_map(|extra| {
        let Extra::Item(mut offer) = extra else {
            return Some(extra);
        };
        let stays = match &mut offer.does {
            // They are read by the agent, which is only in our own engine.
            Does::Look(tab) => *tab != crate::pane::FILES,
            Does::Tell(event) => can_act || !matches!(event, ListEvent::Run(_)),
            Does::Open(inside) => {
                *inside = elsewhere(std::mem::take(inside), can_act);
                !inside.is_empty()
            }
            Does::Verb(_) | Does::Ask(_) => can_act,
            Does::Edit(_) | Does::Call(_) => can_act && offer.anywhere,
        };
        stays.then_some(Extra::Item(offer))
    });
    left.collect()
}

/// Something to ask the engine for that no verb stands for.
#[derive(Clone)]
pub struct Asked {
    /// While it is being done, such as `Connecting`.
    pub doing: &'static str,
    /// What could not be done, if it cannot, such as `connect web to shared`.
    pub what: String,
    ask: Rc<dyn Fn() -> Deed>,
}

impl Asked {
    pub fn deed(&self) -> Deed {
        (self.ask)()
    }
}

impl Offer {
    pub fn new(label: impl Into<SharedString>, does: Does) -> Self {
        Self {
            label: label.into(),
            icon: None,
            keys: None,
            off: None,
            losing: false,
            anywhere: false,
            does,
        }
    }

    pub fn verb(verb: Verb) -> Self {
        Self {
            keys: verb.keys(),
            ..Self::new(verb.label(), Does::Verb(verb)).icon(verb.icon())
        }
    }

    /// Puts `text` in the clipboard.
    pub fn copy(label: impl Into<SharedString>, text: String) -> Self {
        let copy = move |_: &Entity<Store>, _: &mut Window, cx: &mut App| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        };
        Self::new(label, Does::Call(Rc::new(copy))).icon(Icon::Copy)
    }

    /// Opens a form about the item, which `make` makes. The form gives the keyboard to its
    /// first field itself.
    pub fn edit<F: Render + EventEmitter<FormEvent>>(
        label: impl Into<SharedString>,
        make: impl Fn(Entity<Store>, &mut Window, &mut Context<F>) -> F + 'static,
    ) -> Self {
        let make = Rc::new(make);
        let edit = move |store: &Entity<Store>, window: &mut Window, cx: &mut App| {
            let (store, make) = (store.clone(), make.clone());
            let form = cx.new(|cx| make(store, window, cx));
            cx.new(|cx| AnyForm::new(form, cx))
        };
        Self::new(label, Does::Edit(Rc::new(edit)))
    }

    /// Asks the engine for something else. `doing` and `what` are as in [`Asked`].
    pub fn ask(
        label: impl Into<SharedString>,
        doing: &'static str,
        what: String,
        ask: impl Fn() -> Deed + 'static,
    ) -> Self {
        let ask = Rc::new(ask);
        Self::new(label, Does::Ask(Asked { doing, what, ask }))
    }

    /// Asks Docker. `doing` and `what` are as in [`Asked`].
    pub fn docker(
        label: impl Into<SharedString>,
        doing: &'static str,
        what: String,
        ask: impl Fn(&Engine) -> io::Result<()> + Clone + Send + 'static,
    ) -> Self {
        Self::ask(label, doing, what, move || Deed::docker(ask.clone()))
    }

    /// Opens a menu of its own, which is off for a reason while there is nothing in it.
    pub fn open(label: impl Into<SharedString>, extras: Vec<Extra>, nothing: &'static str) -> Self {
        let off = extras.is_empty().then(|| nothing.into());
        Self {
            off,
            ..Self::new(label, Does::Open(extras))
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Offers it for another computer too: see [`Self::anywhere`].
    pub fn anywhere(self) -> Self {
        Self {
            anywhere: true,
            ..self
        }
    }

    /// Puts it at the end of the menu, with the deleting: it loses something.
    pub fn losing(self) -> Self {
        Self {
            losing: true,
            ..self
        }
    }

    /// Whether it loses something.
    pub fn loses(&self) -> bool {
        self.losing || matches!(self.does, Does::Verb(verb) if verb.asks())
    }

    /// Whether `verb` can be chosen in it.
    pub fn offers(&self, verb: Verb) -> bool {
        self.off.is_none()
            && match &self.does {
                Does::Verb(own) => *own == verb,
                Does::Open(extras) => offered(extras, verb),
                _ => false,
            }
    }
}

/// Whether `verb` can be chosen in one of `extras`.
pub fn offered(extras: &[Extra], verb: Verb) -> bool {
    extras
        .iter()
        .any(|extra| matches!(extra, Extra::Item(offer) if offer.offers(verb)))
}
