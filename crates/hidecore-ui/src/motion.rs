//! Whether things may move: not for who asked the system for less motion. GPUI then holds
//! its animations, and the icon in the menu bar shows only how things are.

use gpui::{App, Global};

/// Changes with the wish, for who moves something on its own. The wish itself is
/// [`App::reduce_motion`].
pub struct Changed;

impl Global for Changed {}

/// Asks the system as the app begins, and follows it where it tells.
pub fn follow(cx: &mut App) {
    look(cx);
    #[cfg(target_os = "linux")]
    cx.spawn(async move |cx| {
        if let Err(error) = portal::follow(cx).await {
            log::debug!("the desktop does not say whether things may move: {error}");
        }
    })
    .detach();
}

/// Asks again, where asking costs nothing.
pub fn look(cx: &mut App) {
    #[cfg(target_os = "macos")]
    set(hidecore_platform::macos::reduces_motion(), cx);
    #[cfg(windows)]
    set(hidecore_platform::windows::reduces_motion(), cx);
    #[cfg(target_os = "linux")]
    let _ = cx;
}

fn set(less: bool, cx: &mut App) {
    if cx.reduce_motion() != less {
        cx.set_reduce_motion(less);
        cx.set_global(Changed);
    }
}

#[cfg(target_os = "linux")]
mod portal {
    use futures::StreamExt;
    use gpui::AsyncApp;
    use zbus::zvariant::{OwnedValue, Value};
    use zbus::{Connection, Proxy};

    /// Of all desktops, the older one of GNOME, which says the opposite, and the older
    /// one of KDE: how long its animations take, which is nothing for who wants none.
    const LESS: (&str, &str) = ("org.freedesktop.appearance", "reduced-motion");
    const MOVES: (&str, &str) = ("org.gnome.desktop.interface", "enable-animations");
    const TAKES: (&str, &str) = ("org.kde.kdeglobals.KDE", "AnimationDurationFactor");

    pub async fn follow(cx: &mut AsyncApp) -> zbus::Result<()> {
        let bus = Connection::session().await?;
        let settings = Proxy::new(
            &bus,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings",
        )
        .await?;
        let mut changes = settings.receive_signal("SettingChanged").await?;
        loop {
            let mut less = false;
            for setting in [LESS, MOVES, TAKES] {
                let value: zbus::Result<OwnedValue> = settings.call("ReadOne", &setting).await;
                less |= value.is_ok_and(|value| says_less(setting, &value));
            }
            cx.update(|cx| super::set(less, cx));
            if changes.next().await.is_none() {
                return Ok(());
            }
        }
    }

    fn says_less(setting: (&str, &str), value: &Value) -> bool {
        match value {
            Value::U32(less) => setting == LESS && *less == 1,
            Value::Bool(moves) => setting == MOVES && !moves,
            Value::Str(factor) => setting == TAKES && factor.parse() == Ok(0.0_f32),
            _ => false,
        }
    }

    #[test]
    fn only_who_asked_for_less_gets_less() {
        assert!(says_less(LESS, &Value::U32(1)));
        assert!(!says_less(LESS, &Value::U32(0)));
        assert!(says_less(MOVES, &Value::Bool(false)));
        assert!(!says_less(MOVES, &Value::Bool(true)));
        assert!(says_less(TAKES, &Value::from("0")));
        assert!(!says_less(TAKES, &Value::from("0.5")));
        assert!(!says_less(TAKES, &Value::from("")));
    }
}
