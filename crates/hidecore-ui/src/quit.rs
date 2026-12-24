//! Quitting by the user's word: what the app itself is doing, such as a pull, would stop
//! with it, so then it asks first.

use gpui::{App, Global, PromptButton, PromptLevel, WeakEntity};

use crate::shown;
use crate::store::Store;

/// Where the work is: on this computer, and on others.
#[derive(Default)]
struct Works(Vec<WeakEntity<Store>>);

impl Global for Works {}

/// Whether the question is on the screen.
#[derive(Default)]
struct Asking(bool);

impl Global for Asking {}

/// Has [`quit`] ask about the work of `store` too, for as long as that is there.
pub fn follow(store: WeakEntity<Store>, cx: &mut App) {
    let stores = &mut cx.default_global::<Works>().0;
    stores.retain(|store| store.upgrade().is_some());
    stores.push(store);
}

/// What goes on that would stop with the app.
pub fn under_way(cx: &App) -> Vec<String> {
    let stores = cx.try_global::<Works>().into_iter();
    let stores = stores.flat_map(|works| &works.0);
    let stores = stores.filter_map(WeakEntity::upgrade);
    stores
        .flat_map(|store| store.read(cx).under_way(cx))
        .collect()
}

/// Quits, after a question if something goes on.
pub fn quit(cx: &mut App) {
    let going = under_way(cx);
    if going.is_empty() {
        return cx.quit();
    }
    // It may be away, and asked by its icon.
    crate::menu_bar::show_window(cx);
    if std::mem::replace(&mut cx.default_global::<Asking>().0, true) {
        return;
    }
    shown::in_window(cx, move |window, cx| {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Quit hideCore now?",
            Some(&lost(&going)),
            &[PromptButton::ok("Quit"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |cx| {
            let quits = answer.await == Ok(0);
            cx.update(|cx| {
                cx.set_global(Asking(false));
                if quits {
                    cx.quit();
                }
            });
        })
        .detach();
    });
}

fn lost(going: &[String]) -> String {
    let (these, stop) = match going {
        [one] => (format!("{one} is not finished"), "It stops"),
        all => (
            format!("Not finished: {}", all.join(", ")),
            "All of it stops",
        ),
    };
    format!("{these}. {stop}, and what is done by then stays. Containers go on.")
}

#[cfg(test)]
mod tests {
    use std::io;

    use gpui::{AppContext, Empty, TestAppContext};
    use hidecore_client::live::Snapshot;

    use super::*;
    use crate::work::{Job, Work};

    #[gpui::test]
    fn it_asks_while_something_goes_on(cx: &mut TestAppContext) {
        let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
        let (_, cx) = cx.add_window_view(|window, cx| {
            shown::set(window, cx);
            Empty
        });
        cx.update(|_, cx| {
            follow(store.downgrade(), cx);
            assert!(under_way(cx).is_empty());
        });
        let job = Job::new("Pulling nginx", "pull nginx", |_, worker| {
            while !worker.is_stopped() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(io::ErrorKind::Interrupted.into())
        });
        let work = cx.new(|cx| Work::for_a_test(job, cx));
        store.update(cx, |store, cx| store.follow("images", work.clone(), cx));
        // Twice, with one question.
        cx.update(|_, cx| quit(cx));
        cx.update(|_, cx| quit(cx));
        cx.run_until_parked();
        let (question, lost) = cx.pending_prompt().expect("a question");
        assert_eq!(question, "Quit hideCore now?");
        assert!(
            lost.starts_with("Pulling nginx is not finished. "),
            "{lost}"
        );
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert!(!work.read_with(cx, |work, _| work.is_over()));
        cx.update(|_, cx| quit(cx));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt(), "it asks again");
    }

    #[test]
    fn several_are_named() {
        let going = ["Pulling nginx".to_owned(), "Building shop".to_owned()];
        assert!(lost(&going).starts_with("Not finished: Pulling nginx, Building shop. All of"));
    }
}
