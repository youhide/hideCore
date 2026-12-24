//! What `ssh` asks on the way to another computer (ADR 0039), in the place of what that
//! computer would show.
//!
//! The words are those of `ssh`, or of a server that may be anybody's. They stand in a frame
//! that says so, apart from hideCore's own.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, FontWeight, Role, SharedString, WeakEntity,
    Window, div, prelude::*, px,
};
use hidecore_client::remote::{About, Answer, Key, Question};

use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::button;

/// How long a server's key has to be on the screen before it can be said yes to. A second
/// click on the button of the last one is no answer to this one.
const READ: Duration = Duration::from_millis(700);

pub struct Asked {
    store: WeakEntity<Store>,
    question: Question,
    /// For what is typed.
    field: Option<(Entity<TextField>, gpui::Subscription)>,
    /// Since when it is on the screen.
    since: Option<Instant>,
    /// Until a page that is longer than the window has scrolled to it.
    unseen: Rc<Cell<bool>>,
    given: bool,
}

impl Asked {
    pub fn new(
        store: WeakEntity<Store>,
        question: Question,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = matches!(question.about, About::Secret(_)).then(|| {
            let field = cx.new(|cx| TextField::new("", "Your answer", window, cx).into_secret());
            let events = cx.subscribe(&field, |this, _, event, cx| match event {
                TextFieldEvent::Confirmed => this.give(cx),
                TextFieldEvent::Cancelled => this.close(cx),
                TextFieldEvent::Edited => {}
            });
            (field, events)
        });
        Self {
            store,
            question,
            field,
            since: None,
            unseen: Rc::new(Cell::new(true)),
            given: false,
        }
    }

    pub fn id(&self) -> u64 {
        self.question.id
    }

    pub fn unseen(&self) -> &Rc<Cell<bool>> {
        &self.unseen
    }

    pub fn is_about(&self, question: &Question) -> bool {
        self.question.id == question.id
    }

    fn answer(&mut self, answer: Option<Answer>, cx: &mut Context<Self>) {
        // One question has one answer.
        if !std::mem::replace(&mut self.given, true) {
            let id = self.id();
            let _ = self.store.update(cx, |store, _| store.answer(id, answer));
        }
    }

    fn give(&mut self, cx: &mut Context<Self>) {
        if let Some((field, _)) = &self.field {
            let answer = field.update(cx, TextField::take);
            self.answer(Some(answer), cx);
        }
    }

    fn trust(&mut self, cx: &mut Context<Self>) {
        if self.since.is_some_and(|since| since.elapsed() >= READ) {
            self.answer(Some(Answer::yes()), cx);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.answer(None, cx);
    }

    fn buttons(&self, colors: Colors, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let close = button("close-question", "Cancel", colors)
            .debug_selector(|| "close-question".into())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        let mut buttons = vec![close.into_any_element()];
        if !matches!(self.question.about, About::Touch(_)) {
            let store = self.store.clone();
            let open = button("ssh-in-a-terminal", "Connect in a Terminal", colors);
            let open = open.on_click(move |_, _, cx| {
                let _ = store.update(cx, Store::open_terminal);
            });
            buttons.push(open.into_any_element());
        }
        let goes_on = match self.question.about {
            About::Key(_) => button("trust-server", "Trust This Server", colors)
                .debug_selector(|| "trust-server".into())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.trust(cx))),
            About::Secret(_) => button("give-answer", "Answer", colors)
                .debug_selector(|| "give-answer".into())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.give(cx))),
            About::Touch(_) => return buttons,
        };
        buttons.push(goes_on.into_any_element());
        buttons
    }
}

/// The words of somebody else.
fn theirs(whose: &'static str, words: &str, colors: Colors) -> Div {
    let words = SharedString::from(words.to_owned());
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(colors.muted).child(whose))
        .child(
            div()
                .id("their-words")
                .role(Role::Blockquote)
                .aria_label(words.clone())
                .w_full()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .bg(colors.card)
                .font_family(crate::MONOSPACE)
                .text_xs()
                .child(words),
        )
}

fn about_key(key: &Key, colors: Colors) -> Vec<Div> {
    let line = |label: &'static str, text: &str| {
        div()
            .flex()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .w(px(80.))
                    .text_color(colors.muted)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(crate::MONOSPACE)
                    .child(text.to_owned()),
            )
    };
    let facts = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.card)
        .text_xs()
        .child(line("Server", &key.server))
        .child(line("Key", &key.kind))
        .child(line("Fingerprint", &key.fingerprint));
    let mut parts = vec![facts];
    if !key.notes.is_empty() {
        parts.push(theirs("SSH says of this key:", &key.notes, colors));
    }
    parts
}

impl Render for Asked {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        if self.since.is_none() {
            self.since = Some(Instant::now());
            if let Some((field, _)) = &self.field {
                let field = field.clone();
                window.defer(cx, move |window, cx| {
                    field.update(cx, |field, cx| field.focus(window, cx));
                });
            }
        }
        let name = self.store.upgrade();
        let name = name.and_then(|store| Some(store.read(cx).elsewhere()?.name.clone()));
        let name = name.unwrap_or_default();
        let (title, text, parts) = match &self.question.about {
            About::Key(key) => (
                format!("Is this really {name}?"),
                "Your SSH has not seen this server's key before. Compare the fingerprint with one \
                 that you have from the server itself, or from who runs it. If they differ, \
                 somebody may be in between."
                    .to_owned(),
                about_key(key, colors),
            ),
            About::Secret(words) => (
                format!("Something is asked on the way to {name}"),
                "Your answer goes to SSH, and hideCore does not keep it.".to_owned(),
                vec![theirs(
                    "In the words of SSH or of the server:",
                    words,
                    colors,
                )],
            ),
            About::Touch(words) => (
                format!("Touch your security key to connect to {name}"),
                String::new(),
                vec![theirs("In the words of SSH:", words, colors)],
            ),
        };
        let again = self.question.again.then(|| {
            div().text_xs().text_color(colors.waiting).child(
                "The same is asked once more: the last answer was not taken, or another step \
                 needs it too.",
            )
        });
        let title = SharedString::from(title);
        div()
            .id("asked")
            .role(Role::Form)
            .aria_label(title.clone())
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children((!text.is_empty()).then(|| {
                let text = div().text_sm().text_color(colors.muted).child(text);
                text.w_full()
            }))
            .children(parts)
            .children(again)
            .children(self.field.as_ref().map(|(field, _)| field.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .children(self.buttons(colors, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use hidecore_client::live::{Far, Snapshot};
    use hidecore_client::remote::State;

    use super::*;
    use crate::trial::{choose, open};
    use crate::volumes::Volumes;

    fn asks(id: u64, about: About) -> Snapshot {
        let question = Question {
            id,
            about,
            again: false,
        };
        Snapshot {
            far: Some(Far {
                name: "nas".into(),
                connection: State::Asking(question),
                seen: None,
            }),
            ..Snapshot::default()
        }
    }

    fn key() -> About {
        About::Key(Key {
            server: "nas ([192.0.2.7]:22)".into(),
            kind: "ED25519".into(),
            fingerprint: "SHA256:abc".into(),
            notes: String::new(),
        })
    }

    fn answers(store: &Entity<Store>, cx: &mut VisualTestContext) -> Vec<(u64, bool)> {
        store.read_with(cx, |store, _| store.answers.clone())
    }

    #[gpui::test]
    fn an_unknown_server_is_trusted_only_by_a_click(cx: &mut TestAppContext) {
        let (trial, cx) = open::<Volumes>(asks(1, key()), cx);
        let store = trial.read_with(cx, |trial, _| trial.store.clone());
        // Too soon to have been read: such as the second click of a double one.
        choose("trust-server", cx);
        // No key says yes.
        cx.simulate_keystrokes("enter space y");
        assert!(answers(&store, cx).is_empty());
        std::thread::sleep(READ);
        cx.simulate_keystrokes("enter space y");
        assert!(answers(&store, cx).is_empty());
        choose("trust-server", cx);
        choose("trust-server", cx);
        assert_eq!(answers(&store, cx), [(1, true)]);
        // The next one, of the computer behind it, is another question.
        store.update(cx, |store, cx| store.hear_for_a_test(asks(2, key()), cx));
        cx.run_until_parked();
        choose("trust-server", cx);
        assert_eq!(answers(&store, cx), [(1, true)]);
        choose("close-question", cx);
        assert_eq!(answers(&store, cx), [(1, true), (2, false)]);
    }

    #[gpui::test]
    fn what_is_typed_is_given_once(cx: &mut TestAppContext) {
        let secret = |id| asks(id, About::Secret("(ana@nas) Code:".into()));
        let (trial, cx) = open::<Volumes>(secret(1), cx);
        let store = trial.read_with(cx, |trial, _| trial.store.clone());
        // The keyboard is there already.
        cx.simulate_input("123456");
        let asked = store.read_with(cx, |store, _| store.asked().unwrap().clone());
        let typed = |asked: &Entity<Asked>, cx: &mut VisualTestContext| {
            asked.read_with(cx, |asked, cx| {
                asked.field.as_ref().unwrap().0.read(cx).text().to_owned()
            })
        };
        assert_eq!(typed(&asked, cx), "123456");
        // News that change nothing leave it as it is.
        store.update(cx, |store, cx| store.hear_for_a_test(secret(1), cx));
        cx.run_until_parked();
        assert_eq!(typed(&asked, cx), "123456");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("enter");
        assert_eq!(answers(&store, cx), [(1, true)]);
        assert_eq!(typed(&asked, cx), "");
        // The next one begins empty, and Escape closes it.
        store.update(cx, |store, cx| store.hear_for_a_test(secret(2), cx));
        cx.run_until_parked();
        let next = store.read_with(cx, |store, _| store.asked().unwrap().clone());
        assert!(next != asked && typed(&next, cx).is_empty());
        cx.simulate_keystrokes("escape");
        assert_eq!(answers(&store, cx), [(1, true), (2, false)]);
        // Over, nothing is left of it.
        let mut over = secret(2);
        over.far.as_mut().unwrap().connection = State::Connecting;
        store.update(cx, |store, cx| store.hear_for_a_test(over, cx));
        store.read_with(cx, |store, _| assert!(store.asked().is_none()));
    }
}
