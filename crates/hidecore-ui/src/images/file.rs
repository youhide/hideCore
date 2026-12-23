//! Images in files: saving one, and loading what is in one. The system asks which file.

use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, AppContext as _, Entity, PathPromptOptions, PromptButton, PromptLevel, Window};
use hidecore_client::images;
use hidecore_client::model::Image;

use super::{Images, whole_name};
use crate::extra::{Does, Offer};
use crate::files::for_copies;
use crate::list::{Kind, names};
use crate::shown;
use crate::store::Store;
use crate::work::Job;

fn begin(store: &Entity<Store>, job: Job, cx: &mut App) {
    store.update(cx, |store, cx| store.begin_in_sight(Images::NAME, job, cx));
}

/// Of an answer to where a file is: nothing if the user gave up, and why there was no
/// question as the job's own failure.
fn asked<T, E: std::fmt::Display>(picked: Result<Option<T>, E>) -> Option<io::Result<T>> {
    let failed = |error| io::Error::other(format!("there was no way to ask for a file: {error}"));
    picked.map_err(failed).transpose()
}

pub fn save(image: &Image) -> Offer {
    let name = whole_name(image).to_owned();
    let names = if image.tags.is_empty() {
        vec![image.id.clone()]
    } else {
        image.tags.clone()
    };
    let call = move |store: &Entity<Store>, _: &mut Window, cx: &mut App| {
        let file = format!("{}.tar", name.replace(['/', ':'], "-"));
        let picked = cx.prompt_for_new_path(&for_copies(), Some(&file));
        let (store, name, names) = (store.clone(), name.clone(), names.clone());
        cx.spawn(async move |cx| {
            let Ok(picked) = picked.await else { return };
            let Some(to) = asked(picked) else { return };
            let job = Job::docker(
                format!("Saving {name}"),
                format!("save {name}"),
                move |engine, worker| images::save(engine, &names, &to?, worker),
            );
            cx.update(|cx| begin(&store, job, cx));
        })
        .detach();
    };
    Offer::new("Save to File…", Does::Call(Rc::new(call)))
}

pub fn load() -> Offer {
    let call = |store: &Entity<Store>, _: &mut Window, cx: &mut App| ask_and_load(store, cx);
    Offer::new("Load from File…", Does::Call(Rc::new(call)))
}

pub fn ask_and_load(store: &Entity<Store>, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Load".into()),
    });
    let store = store.clone();
    cx.spawn(async move |cx| {
        let Ok(picked) = picked.await else { return };
        let picked = picked.map(|paths| paths.and_then(|mut paths| paths.pop()));
        match asked(picked) {
            None => {}
            Some(Ok(from)) => {
                let file = from.clone();
                let looked = cx.background_spawn(async move { images::contents(&file) });
                let contents = looked.await;
                cx.update(|cx| {
                    let images = store.read(cx).snapshot().images.clone();
                    let lost = match contents {
                        Ok(contents) => lost(contents.map(|contents| contents.taken(&images))),
                        // Loading it says the same.
                        Err(_) => None,
                    };
                    load_after(lost, store, from, cx);
                });
            }
            Some(Err(error)) => {
                let job = Job::docker("Loading images", "load images", |_, _| Err(error));
                cx.update(|cx| begin(&store, job, cx));
            }
        }
    })
    .detach();
}

/// What is said before images are loaded, if they take names from others. `None` for a
/// file that does not tell its own.
fn lost(taken: Option<Vec<String>>) -> Option<String> {
    let Some(taken) = taken else {
        return Some(
            "This file does not say which images are in it. A name that an image here has too \
             goes to the one in the file, and the one here stays without it."
                .to_owned(),
        );
    };
    let all: Vec<_> = taken.iter().map(String::as_str).collect();
    match &all[..] {
        [] => None,
        [one] => Some(format!(
            "{one} is the name of another image here. It goes to the one in the file, and the \
             one here stays without it."
        )),
        all => Some(format!(
            "Other images here have these names: {}. They go to those in the file, and the ones \
             here stay without them.",
            names(all)
        )),
    }
}

/// Loads the file, at once if nothing is lost by it.
fn load_after(lost: Option<String>, store: Entity<Store>, from: PathBuf, cx: &mut App) {
    let Some(lost) = lost else {
        return begin(&store, loading(&from), cx);
    };
    shown::in_window(cx, move |window, cx| {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Load {}?", file_name(&from)),
            Some(&lost),
            &[PromptButton::ok("Load"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| begin(&store, loading(&from), cx));
            }
        })
        .detach();
    });
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn loading(from: &Path) -> Job {
    let (name, from) = (file_name(from), from.to_owned());
    Job::docker(
        format!("Loading {name}"),
        format!("load {name}"),
        move |engine, worker| images::load(engine, &from, worker),
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// As if the user had chosen the file.
    pub fn chosen(store: Entity<Store>, taken: Option<Vec<String>>, cx: &mut App) {
        load_after(lost(taken), store, "/x/images.tar".into(), cx);
    }

    #[test]
    fn what_a_file_takes_is_said() {
        assert_eq!(lost(Some(Vec::new())), None);
        let one = lost(Some(vec!["shop:1".into()])).unwrap();
        assert!(one.starts_with("shop:1 is the name of another"), "{one}");
        let two = lost(Some(vec!["shop:1".into(), "db:2".into()])).unwrap();
        assert!(two.contains("these names: shop:1, db:2."), "{two}");
        assert!(lost(None).unwrap().contains("does not say"));
    }
}
