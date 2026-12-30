//! News of a newer hideCore, in a line under the sections, and the way to it
//! (ADR 0022): downloaded when the user says so, and put in this one's place
//! when they say so again, since that stops what runs.
//!
//! What nobody installed, as a development build, is not updated. To see this
//! there, build with the `testing` feature and start the app with
//! `HIDECORE_TEST_UPDATE` naming a folder: a server in it says that there is a
//! new version of an app that is only a folder.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, IntoElement, PromptButton, PromptLevel,
    Render, SharedString, Stateful, Subscription, Task, Window, div, prelude::*,
};
use hidecore_client::config;
use hidecore_client::show::{self, Size};
use hidecore_core::paths::Paths;
use hidecore_update::{Failure, RELEASES_PAGE, Ready, Release, Unfinished, Updater, Version};

use crate::icons::Icon;
use crate::quit;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, accent_button, button, icon_button, strip};

/// The first look waits for the app to settle; then one an hour, a single
/// request, well inside GitHub's 60 an hour.
const FIRST: Duration = Duration::from_secs(10);
const EVERY: Duration = Duration::from_secs(60 * 60);
/// After a wake, time for the network to come back.
const AFTER_WAKE: Duration = Duration::from_secs(30);

/// How often the app asks to quit after an update, and how long after the last time. It is
/// less than what waits for it to be gone has patience for.
const QUITS: u32 = 300;
const QUIT_AGAIN: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
enum State {
    Quiet,
    Looking,
    /// This is the latest.
    Latest,
    Available(Release),
    Downloading(Release, u64),
    Ready(Release, Ready),
    Replacing(Version),
    /// What went wrong, and the page to get a release from by hand.
    Failed(SharedString, String),
    /// The old version is still here, or came back, and where to read more of it. It stays
    /// until the user closes it or tries again, also when the app is opened anew.
    Unfinished(Unfinished, Option<PathBuf>),
}

/// Whether another version takes this one's place now. This one then goes by itself,
/// once it has seen the other open.
#[cfg(target_os = "linux")]
struct Replacing(bool);

#[cfg(target_os = "linux")]
impl gpui::Global for Replacing {}

#[cfg(target_os = "linux")]
pub fn is_replacing(cx: &gpui::App) -> bool {
    cx.try_global::<Replacing>().is_some_and(|now| now.0)
}

pub struct Updates {
    store: Entity<Store>,
    /// `None` where there is nothing to update.
    updater: Option<Arc<Updater>>,
    /// Why this app cannot replace itself.
    obstacle: Option<String>,
    state: State,
    /// The update that did not end well, until the user closes its line or a new one is in
    /// place: whatever fails on the way there leaves the way to try once more.
    unfinished: Option<Unfinished>,
    /// The version the user does not want to hear of now.
    dismissed: Option<Version>,
    /// Why what is ready could not take this one's place, for the user to put right.
    not_yet: Option<SharedString>,
    cancel: Arc<AtomicBool>,
    work: Option<Task<()>>,
    _looking: Task<()>,
    _wake: Subscription,
}

impl Updates {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self::of(updater(), store, cx)
    }

    fn of(updater: Option<Updater>, store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let updater = updater.map(Arc::new);
        let looking = match updater.clone() {
            Some(updater) => cx.spawn(async move |this, cx| {
                let obstacle = cx.background_spawn(async move {
                    // The app that this one replaced, if it just did.
                    updater.clean();
                    // Then the installer is gone, if it opened this one.
                    (updater.obstacle(), unfinished(&updater))
                });
                let (obstacle, unfinished) = obstacle.await;
                let _ = this.update(cx, |this, cx| {
                    this.obstacle = obstacle;
                    if let (State::Quiet, Some((unfinished, log))) = (&this.state, unfinished) {
                        this.did_not_finish(unfinished, log, cx);
                    }
                });
                cx.background_executor().timer(FIRST).await;
                while this.update(cx, |this, cx| this.look(false, cx)).is_ok() {
                    cx.background_executor().timer(EVERY).await;
                }
            }),
            None => Task::ready(()),
        };
        // A computer that slept through a release hears of it on waking, not
        // up to an hour later.
        let this = cx.weak_entity();
        let wake = cx.on_system_wake(move |cx| {
            let this = this.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(AFTER_WAKE).await;
                let _ = this.update(cx, |this, cx| this.look(false, cx));
            })
            .detach();
        });
        Self {
            store,
            updater,
            obstacle: None,
            state: State::Quiet,
            unfinished: None,
            dismissed: None,
            not_yet: None,
            cancel: Arc::default(),
            work: None,
            _looking: looking,
            _wake: wake,
        }
    }

    /// `hideCore 0.1.0`, where it can be updated.
    pub fn version(&self) -> Option<String> {
        let updater = self.updater.as_ref()?;
        Some(format!("hideCore {}", updater.current()))
    }

    /// The new version there is, unless the user closed its line.
    pub fn news(&self) -> Option<&Version> {
        match &self.state {
            State::Available(release) if self.dismissed.as_ref() != Some(&release.version) => {
                Some(&release.version)
            }
            _ => None,
        }
    }

    /// Looks because the user asked: the answer shows whatever it is.
    pub fn look_now(&mut self, cx: &mut Context<Self>) {
        self.look(true, cx);
    }

    fn look(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(updater) = self.updater.clone() else {
            return;
        };
        // One that is on its way, or ready, is news enough. So is one that failed.
        let busy = matches!(
            self.state,
            State::Looking
                | State::Downloading(..)
                | State::Ready(..)
                | State::Replacing(_)
                | State::Unfinished(..)
        );
        if asked {
            self.dismissed = None;
            cx.notify();
        }
        if busy {
            return;
        }
        if asked {
            self.state = State::Looking;
        }
        let unfinished = self.unfinished.clone();
        self.work = Some(cx.spawn(async move |this, cx| {
            let look = cx.background_spawn(async move {
                let wanted = asked || {
                    let config = Paths::current().and_then(|paths| config::read(&paths).ok());
                    config.is_none_or(|config| config.updates.check)
                };
                wanted.then(|| match &unfinished {
                    Some(unfinished) => updater.look_again(unfinished),
                    None => updater.look(),
                })
            });
            let Some(found) = look.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.state = match found {
                    Ok(Some(release)) => State::Available(release),
                    Ok(None) if asked => State::Latest,
                    Err(error) if asked => State::Failed(
                        format!("Could not look for a new version: {error}").into(),
                        RELEASES_PAGE.to_owned(),
                    ),
                    // What nobody asked for says nothing unless it has news.
                    Ok(None) => return,
                    Err(error) => {
                        log::warn!("could not look for a new version: {error}");
                        return;
                    }
                };
                cx.notify();
            });
        }));
    }

    fn did_not_finish(&mut self, update: Unfinished, log: Option<PathBuf>, cx: &mut Context<Self>) {
        self.unfinished = Some(update.clone());
        self.state = State::Unfinished(update, log);
        cx.notify();
    }

    /// Gets the release of an update that failed, without another word to say yes to.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        let (Some(updater), Some(unfinished)) = (self.updater.clone(), self.unfinished.clone())
        else {
            return;
        };
        self.state = State::Looking;
        self.dismissed = None;
        cx.notify();
        self.work = Some(cx.spawn(async move |this, cx| {
            let look = cx.background_spawn(async move { updater.look_again(&unfinished) });
            let found = look.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match found {
                    Ok(Some(release)) if release.package.is_some() && this.obstacle.is_none() => {
                        return this.download(release, cx);
                    }
                    Ok(Some(release)) => State::Available(release),
                    Ok(None) => State::Latest,
                    Err(error) => State::Failed(
                        format!("Could not look for a new version: {error}").into(),
                        RELEASES_PAGE.to_owned(),
                    ),
                };
                cx.notify();
            });
        }));
    }

    fn download(&mut self, release: Release, cx: &mut Context<Self>) {
        let Some(updater) = self.updater.clone() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.state = State::Downloading(release.clone(), 0);
        cx.notify();
        let (tell, mut told) = mpsc::unbounded();
        let wanted = release.clone();
        let prepared = cx.background_spawn(async move {
            // The bar has only so many steps to show.
            let mut said = 0;
            updater.prepare(&wanted, &cancel, &mut |bytes| {
                if bytes - said >= 1_000_000 {
                    said = bytes;
                    let _ = tell.unbounded_send(bytes);
                }
            })
        });
        self.work = Some(cx.spawn(async move |this, cx| {
            while let Some(bytes) = told.next().await {
                let updated = this.update(cx, |this, cx| {
                    if let State::Downloading(_, so_far) = &mut this.state {
                        *so_far = bytes;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
            let result = prepared.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(ready) => State::Ready(release, ready),
                    Err(error) => State::Failed(
                        format!("Could not get hideCore {}: {error}", release.version).into(),
                        release.page,
                    ),
                };
                cx.notify();
            });
        }));
    }

    fn give_up(&mut self, release: Release, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.work = None;
        self.state = State::Available(release);
        cx.notify();
    }

    /// Says what stops, if anything does, and updates once the user agrees.
    fn update_app(
        &mut self,
        release: Release,
        ready: Ready,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let going = quit::under_way(cx).join(", ");
        let going = Some(going).filter(|going| !going.is_empty());
        let stops = show::what_stops(self.store.read(cx).snapshot());
        let stops = match (stops, going) {
            (Some(stops), Some(going)) => format!("{stops}, and what goes on: {going}"),
            (Some(stops), None) => stops,
            (None, Some(going)) => format!("what goes on: {going}"),
            (None, None) => return self.replace(release, ready, cx),
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Update to hideCore {} now?", release.version),
            Some(&format!(
                "This stops {stops}. Docker starts again the containers with a restart policy. \
                 Nothing in hideCore is deleted."
            )),
            &[PromptButton::ok("Update"), PromptButton::cancel("Later")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.replace(release, ready, cx));
            }
        })
        .detach();
    }

    fn replace(&mut self, release: Release, ready: Ready, cx: &mut Context<Self>) {
        let Some(updater) = self.updater.clone() else {
            return;
        };
        self.not_yet = None;
        self.state = State::Replacing(release.version.clone());
        #[cfg(target_os = "linux")]
        cx.set_global(Replacing(true));
        cx.notify();
        self.work = Some(cx.spawn(async move |this, cx| {
            let waiting = ready.clone();
            let applied = cx.background_spawn(async move {
                let result = updater.apply(&ready);
                let unfinished = result.is_err().then(|| unfinished(&updater)).flatten();
                (result, unfinished)
            });
            let (result, unfinished) = applied.await;
            if result.is_ok() {
                // The new one is open, or opens once this one is gone. macOS refuses to
                // quit while a question is on the screen, and does not say so. The one on
                // the window is waited for; another, such as for a folder, is not seen.
                for _ in 0..QUITS {
                    cx.update(|cx| {
                        if !is_asking(cx) {
                            cx.quit();
                        }
                    });
                    cx.background_executor().timer(QUIT_AGAIN).await;
                }
                log::error!("hideCore was updated and did not quit");
            }
            let _ = this.update(cx, |this, cx| {
                #[cfg(target_os = "linux")]
                cx.set_global(Replacing(false));
                if let Some((unfinished, log)) = unfinished {
                    return this.did_not_finish(unfinished, log, cx);
                }
                let version = &release.version;
                let problem = match result {
                    Ok(()) => format!(
                        "hideCore {version} is installed, and this one did not quit. Quit it: \
                         the new one opens then, or can be opened."
                    ),
                    Err(Failure::NotYet(error)) => {
                        this.not_yet = Some(error.to_string().into());
                        this.state = State::Ready(release, waiting);
                        return cx.notify();
                    }
                    Err(Failure::Kept(error)) => {
                        format!("Could not update to hideCore {version}: {error}")
                    }
                    Err(Failure::Replaced(error)) => format!(
                        "hideCore {version} is installed, and did not open: {error}. Quit this \
                         one and open it."
                    ),
                };
                this.state = State::Failed(problem.into(), release.page);
                cx.notify();
            });
        }));
    }

    fn dismiss(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        match &self.state {
            State::Available(release) | State::Ready(release, _) => {
                self.dismissed = Some(release.version.clone());
            }
            _ => {
                if let (Some(updater), Some(_)) = (&self.updater, self.unfinished.take()) {
                    updater.forget();
                }
                self.state = State::Quiet;
            }
        }
        cx.notify();
    }

    /// What the line says, and its buttons.
    fn line(&self, colors: Colors, cx: &mut Context<Self>) -> Option<(String, Vec<AnyElement>)> {
        let open = |button: Stateful<Div>, page: &str| {
            let page = page.to_owned();
            button
                .on_click(move |_, _, cx| cx.open_url(&page))
                .into_any_element()
        };
        let again = || {
            accent_button("update-again", "Try Again", colors)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.try_again(cx)))
                .into_any_element()
        };
        let close = icon_button("dismiss-update", Icon::Close, "Dismiss", colors)
            .on_click(cx.listener(Self::dismiss))
            .into_any_element();
        Some(match &self.state {
            State::Quiet => return None,
            State::Available(release) | State::Ready(release, _)
                if self.dismissed.as_ref() == Some(&release.version) =>
            {
                return None;
            }
            State::Looking => ("Looking for a new version…".into(), Vec::new()),
            State::Latest => {
                let version = self.version().unwrap_or_default();
                (format!("{version} is the latest version."), vec![close])
            }
            State::Available(release) => {
                let mut text = format!("hideCore {} is out.", release.version);
                let get = match (&release.package, &self.obstacle) {
                    (Some(_), None) => {
                        let release = release.clone();
                        accent_button("download-update", "Install", colors)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.download(release.clone(), cx);
                            }))
                            .into_any_element()
                    }
                    (package, obstacle) => {
                        if let (Some(_), Some(obstacle)) = (package, obstacle) {
                            text.push_str(&format!(
                                " It cannot replace this one by itself: {obstacle}."
                            ));
                        }
                        open(
                            accent_button("get-update", "Download", colors),
                            &release.page,
                        )
                    }
                };
                let news = open(button("update-news", "What's New", colors), &release.page);
                (text, vec![news, get, close])
            }
            State::Downloading(release, bytes) => {
                let size = release.package.as_ref().map_or(0, |package| package.size);
                let text = if *bytes + 1_000_000 > size && size > 0 {
                    format!("Checking hideCore {}…", release.version)
                } else {
                    format!(
                        "Downloading hideCore {}: {} of {}",
                        release.version,
                        Size(*bytes),
                        Size(size)
                    )
                };
                let release = release.clone();
                let cancel = button("cancel-update", "Cancel", colors).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| this.give_up(release.clone(), cx),
                ));
                (text, vec![cancel.into_any_element()])
            }
            State::Ready(release, ready) => {
                let version = &release.version;
                let text = match &self.not_yet {
                    None => format!(
                        "hideCore {version} is ready. Restart to use it: nothing stops until then."
                    ),
                    Some(wrong) => {
                        format!(
                            "Nothing was stopped, because hideCore {version} would not start: {wrong}"
                        )
                    }
                };
                let (release, ready) = (release.clone(), ready.clone());
                let update = accent_button("apply-update", "Restart Now", colors).on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.update_app(release.clone(), ready.clone(), window, cx);
                    }),
                );
                (text, vec![update.into_any_element(), close])
            }
            State::Replacing(version) => (
                format!("Stopping hideCore to update it to {version}. It opens again by itself."),
                Vec::new(),
            ),
            State::Failed(problem, from) => {
                let get = open(button("get-update", "Releases", colors), from);
                let again = self.unfinished.is_some().then(again);
                let actions = [Some(get), again, Some(close)];
                (problem.to_string(), actions.into_iter().flatten().collect())
            }
            State::Unfinished(unfinished, log) => {
                let mut actions = Vec::new();
                if let Some(log) = log.clone() {
                    let show = button("show-update-log", "Show Log", colors)
                        .on_click(move |_, _, cx| cx.reveal_path(&log));
                    actions.push(show.into_any_element());
                }
                // What fails each time can still be done by hand.
                let get = button("get-update", "Releases", colors);
                actions.push(open(get, RELEASES_PAGE));
                actions.extend([again(), close]);
                (unfinished.to_string(), actions)
            }
        })
    }
}

impl Render for Updates {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some((text, actions)) = self.line(colors, cx) else {
            return div().into_any_element();
        };
        let tone = match &self.state {
            State::Failed(..) | State::Unfinished(..) => Tone::Failed,
            State::Ready(..) if self.not_yet.is_some() => Tone::Failed,
            State::Looking | State::Replacing(_) => Tone::Going(None),
            State::Downloading(release, bytes) => {
                let size = release.package.as_ref().map(|package| package.size);
                let size = size.filter(|size| *size > 0);
                Tone::Going(size.map(|size| (*bytes as f32 / size as f32).min(1.)))
            }
            _ => Tone::News,
        };
        strip("update", text, tone, actions, colors).into_any_element()
    }
}

/// Reads files: not for the window's thread.
fn unfinished(updater: &Updater) -> Option<(Unfinished, Option<PathBuf>)> {
    Some((updater.unfinished()?, updater.log()))
}

#[cfg(not(feature = "testing"))]
fn updater() -> Option<Updater> {
    Updater::of_this_app()
}

#[cfg(feature = "testing")]
fn updater() -> Option<Updater> {
    use hidecore_update::testing::{Fake, Server, updater};
    let folder = std::path::PathBuf::from(std::env::var_os("HIDECORE_TEST_UPDATE")?);
    // For as long as the app runs.
    let server = Box::leak(Box::new(Server::start()));
    server.publish("0.2.0", 40_000_000);
    Some(updater(&folder, "0.1.0", server.feed(), &Fake::default()))
}
/// Whether a question on the window keeps the app from quitting.
fn is_asking(cx: &mut App) -> bool {
    #[cfg(target_os = "macos")]
    if let Some(window) = crate::shown::window(cx) {
        let asks = window.update(cx, |_, window, _| {
            hidecore_platform::macos::AppWindow::of(window).is_some_and(|window| window.is_asking())
        });
        return asks.unwrap_or(false);
    }
    let _ = cx;
    false
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use hidecore_client::live::Snapshot;
    use hidecore_update::testing::{Fake, Server, updater};

    use super::*;

    /// An update that was cut, on a computer whose network is not there yet.
    #[gpui::test]
    fn trying_again_without_a_network_leaves_the_way_to_try_once_more(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join("unfinished-update");
        std::fs::write(&mark, "0.1.0\n0.2.0\n").unwrap();
        let server = Server::start();
        let app = updater(folder.path(), "0.1.0", server.feed(), &Fake::default());
        let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
        let updates = cx.new(|cx| Updates::of(Some(app), store, cx));
        cx.run_until_parked();
        let state = |cx: &TestAppContext| updates.read_with(cx, |this, _| this.state.clone());
        assert!(matches!(state(cx), State::Unfinished(..)));

        server.serve("/latest", 503, Vec::new());
        updates.update(cx, Updates::try_again);
        cx.run_until_parked();
        assert!(matches!(state(cx), State::Failed(..)));
        // Opened anew, it is said again.
        assert!(mark.exists());

        server.publish("0.2.0", 1_000);
        updates.update(cx, Updates::try_again);
        cx.run_until_parked();
        let State::Ready(release, _) = state(cx) else {
            panic!("{:?}", state(cx));
        };
        assert_eq!(release.version, Version::new(0, 2, 0));
        assert!(mark.exists());
    }
}
