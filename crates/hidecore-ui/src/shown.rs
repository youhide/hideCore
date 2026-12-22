//! The app's one window, which on Linux comes and goes: a window cannot be hidden
//! there, so putting the app away closes it, and what was in it waits to be shown in
//! a new one. What an entity ties to a window goes through here.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Context, Entity, Global, Subscription, Window};

type Waiting = Box<dyn FnOnce(&mut Window, &mut App)>;

#[derive(Default)]
struct Shown {
    window: Option<AnyWindowHandle>,
    /// What has to be done once there is one.
    waiting: Vec<Waiting>,
}

impl Global for Shown {}

/// Changes when what is there is shown in another window.
#[derive(Default)]
struct Another;

impl Global for Another {}

/// The window, unless the app is away.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn window(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<Shown>()?.window
}

/// Says that the app shows in `window` now.
pub fn set(window: &Window, cx: &mut App) {
    let shown = cx.default_global::<Shown>();
    shown.window = Some(window.window_handle());
    let waiting = std::mem::take(&mut shown.waiting);
    for act in waiting {
        in_window(cx, act);
    }
    cx.set_global(Another);
}

/// Says that the window goes, and returns it.
#[cfg(target_os = "linux")]
pub fn take(cx: &mut App) -> Option<AnyWindowHandle> {
    cx.default_global::<Shown>().window.take()
}

/// Does something in the window: soon, or once there is one again.
pub fn in_window(cx: &mut App, act: impl FnOnce(&mut Window, &mut App) + 'static) {
    let shown = cx.default_global::<Shown>();
    let Some(window) = shown.window else {
        shown.waiting.push(Box::new(act));
        return;
    };
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| act(window, cx));
    });
}

/// As [`Context::subscribe_in`], in whichever window there is.
pub fn subscribe<T: 'static, U, E>(
    entity: &Entity<U>,
    cx: &mut Context<T>,
    hear: fn(&mut T, &Entity<U>, &E, &mut Window, &mut Context<T>),
) -> Subscription
where
    U: gpui::EventEmitter<E> + 'static,
    E: Clone + 'static,
{
    cx.subscribe(entity, move |_, entity, event: &E, cx| {
        let (this, event) = (cx.weak_entity(), event.clone());
        in_window(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| hear(this, &entity, &event, window, cx));
        });
    })
}

/// Makes a subscription to something of `window`'s, and makes it again for every
/// window that comes after it.
pub fn each<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    make: impl Fn(&mut Window, &mut Context<T>) -> Subscription + 'static,
) -> Subscription {
    let now = Rc::new(RefCell::new(make(window, cx)));
    let make = Rc::new(make);
    cx.observe_global::<Another>(move |_, cx| {
        let (this, now, make) = (cx.weak_entity(), now.clone(), make.clone());
        in_window(cx, move |window, cx| {
            let _ = this.update(cx, |_, cx| {
                let another = make(window, cx);
                drop(now.replace(another));
            });
        });
    })
}
