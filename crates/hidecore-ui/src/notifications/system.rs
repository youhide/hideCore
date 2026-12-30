//! Each system's own way to show a notification, and to tell that it was clicked: that comes
//! back as the tag it was sent with. All of it may block, and is for a background thread.

use futures::channel::mpsc::UnboundedSender;

/// One as the system gets it.
pub struct Sent {
    pub tag: String,
    pub title: String,
    pub body: String,
    pub sound: bool,
}

/// The app's icon as a file, which Windows and Linux ask for.
#[cfg(not(target_os = "macos"))]
fn icon() -> Option<std::path::PathBuf> {
    use hidecore_core::paths::Paths;

    let file = Paths::current()?.data_dir.join("icon.png");
    let is_there = std::fs::read(&file).is_ok_and(|now| now == crate::ICON_PNG);
    if !is_there && let Err(error) = std::fs::write(&file, crate::ICON_PNG) {
        log::warn!("could not write {}: {error}", file.display());
        return None;
    }
    Some(file)
}

/// Gets ready to hear of clicks. For when the app starts.
#[cfg(target_os = "macos")]
pub fn listen(clicked: UnboundedSender<String>) {
    let listens = hidecore_platform::macos::notifications::listen(move |tag| {
        let _ = clicked.unbounded_send(tag);
    });
    if !listens {
        log::info!("no notifications: the app runs from outside its bundle");
    }
}

#[cfg(not(target_os = "macos"))]
pub fn listen(_: UnboundedSender<String>) {}

#[cfg(target_os = "macos")]
pub fn send(sent: Sent, _: UnboundedSender<String>) {
    let Sent {
        tag,
        title,
        body,
        sound,
    } = sent;
    hidecore_platform::macos::notifications::notify(tag, title, body, sound, |why| {
        log::warn!("could not show a notification: {why}");
    });
}

/// Gives the app's name and icon to Windows, which asks for them from a program that is no
/// package before it shows what it sends.
#[cfg(windows)]
fn register() {
    let register = || -> windows_registry::Result<()> {
        let key = format!(r"Software\Classes\AppUserModelId\{}", crate::APP_ID);
        let key = windows_registry::CURRENT_USER.create(key)?;
        key.set_string("DisplayName", "hideCore")?;
        if let Some(icon) = icon() {
            key.set_string("IconUri", icon.to_string_lossy())?;
        }
        Ok(())
    };
    if let Err(error) = register() {
        log::warn!("could not register hideCore for notifications: {error}");
    }
}

#[cfg(windows)]
pub fn send(sent: Sent, clicked: UnboundedSender<String>) {
    use tauri_winrt_notification::{Sound, Toast};

    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(register);
    let tag = sent.tag;
    let shown = Toast::new(crate::APP_ID)
        .title(&sent.title)
        .text1(&sent.body)
        .sound(sent.sound.then_some(Sound::Default))
        .on_activated(move |_| {
            let _ = clicked.unbounded_send(tag.clone());
            Ok(())
        })
        .show();
    if let Err(error) = shown {
        log::warn!("could not show a notification: {error}");
    }
}

/// Hands it to a thread that does nothing else: a desktop's notification service that hangs
/// answers nothing for as long as it does, and must not hold up the app's other work with it.
#[cfg(target_os = "linux")]
pub fn send(sent: Sent, clicked: UnboundedSender<String>) {
    use std::sync::OnceLock;
    use std::sync::mpsc::{SyncSender, sync_channel};

    /// How many wait for a service that does not answer. What comes then is not shown.
    const MOST_KEPT: usize = 16;
    type One = (Sent, UnboundedSender<String>);
    static SENDER: OnceLock<Option<SyncSender<One>>> = OnceLock::new();

    let sender = SENDER.get_or_init(|| {
        let (sender, all) = sync_channel::<One>(MOST_KEPT);
        let thread = std::thread::Builder::new().name("notifications".into());
        let started = thread.spawn(move || {
            for (sent, clicked) in all {
                show(sent, clicked);
            }
        });
        match started {
            Ok(_) => Some(sender),
            Err(error) => {
                log::warn!("no notifications: {error}");
                None
            }
        }
    });
    if let Some(sender) = sender
        && sender.try_send((sent, clicked)).is_err()
    {
        log::debug!("a notification is left out: the desktop does not answer");
    }
}

#[cfg(target_os = "linux")]
fn show(sent: Sent, clicked: UnboundedSender<String>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use notify_rust::{Hint, Notification, NotificationResponse};

    /// How many are waited for. A desktop may keep them for days, and each has a thread.
    const MOST_WAITING: usize = 32;
    static WAITING: AtomicUsize = AtomicUsize::new(0);

    // Some desktops take `<b>` or a link in the body for markup.
    let can = notify_rust::get_capabilities();
    let markup = can.is_ok_and(|can| can.iter().any(|one| one == "body-markup"));
    let body = if markup {
        without_markup(&sent.body)
    } else {
        sent.body
    };
    let mut notification = Notification::new();
    notification
        .summary(&sent.title)
        .body(&body)
        .appname("hideCore")
        .hint(Hint::DesktopEntry(crate::APP_ID.into()))
        // What the standard calls a click on the notification itself.
        .action("default", "Show");
    if sent.sound {
        notification.sound_name("message-new-instant");
    } else {
        notification.hint(Hint::SuppressSound(true));
    }
    if let Some(icon) = icon() {
        notification.icon(&icon.to_string_lossy());
    }
    let shown = match notification.show() {
        Ok(shown) => shown,
        Err(error) => return log::warn!("could not show a notification: {error}"),
    };
    if WAITING.fetch_add(1, Ordering::Relaxed) >= MOST_WAITING {
        WAITING.fetch_sub(1, Ordering::Relaxed);
        return;
    }
    let tag = sent.tag;
    let waits = std::thread::Builder::new()
        .name("notification".into())
        .spawn(move || {
            let waited = shown.wait_for_response(|response: &NotificationResponse| {
                if response.is_default_action() {
                    let _ = clicked.unbounded_send(tag);
                }
            });
            if let Err(error) = waited {
                log::debug!("no answer to a notification: {error}");
            }
            WAITING.fetch_sub(1, Ordering::Relaxed);
        });
    if let Err(error) = waits {
        WAITING.fetch_sub(1, Ordering::Relaxed);
        log::debug!("cannot wait for a notification's click: {error}");
    }
}

/// `body` for a desktop that reads markup, to show it as it was written.
#[cfg(any(test, target_os = "linux"))]
fn without_markup(body: &str) -> String {
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_name_is_no_markup() {
        assert_eq!(
            super::without_markup(r#"<a href="x">web</a> R&D"#),
            r#"&lt;a href="x"&gt;web&lt;/a&gt; R&amp;D"#
        );
    }
}
