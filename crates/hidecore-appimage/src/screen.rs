//! Why hideCore did not open, for who opened it from the desktop: in a dialog of
//! whichever program for them is there, or else as a notification.

use std::process::{Command, Stdio};

const TITLE: &str = "hideCore cannot open";

pub fn say(text: &str) {
    let has = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if !has("WAYLAND_DISPLAY") && !has("DISPLAY") {
        return;
    }
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    let text: String = first.chain(letters).collect();
    let ways: [&[&str]; 3] = [
        &[
            "zenity",
            "--error",
            "--no-markup",
            "--width=460",
            "--title",
            TITLE,
            "--text",
            &text,
        ],
        &["kdialog", "--title", TITLE, "--error", &text],
        // systemd's, which hideCore needs anyway. It stays until it is closed.
        &[
            "busctl",
            "--user",
            "call",
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            "susssasa{sv}i",
            "hideCore",
            "0",
            "dialog-error",
            TITLE,
            &text,
            "0",
            "0",
            "0",
        ],
    ];
    for way in ways {
        let shown = Command::new(way[0])
            .args(&way[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // A dialog that is closed by its corner ends with 1.
        if shown.is_ok_and(|status| matches!(status.code(), Some(0 | 1))) {
            return;
        }
    }
}
