//! Whether serial ports can go to Linux at all (ADR 0046).

use gpui::{AnyElement, ClickEvent, Context, Div, div, prelude::*};
use hidecore_client::live::Action;

use super::Settings;
use crate::theme::Colors;
use crate::widgets::toggle;

impl Settings {
    pub(super) fn usb_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        const TITLE: &str = "Give serial ports to Linux";
        let snapshot = self.store.read(cx).snapshot();
        let on = snapshot.usb.wanted;
        // It is the daemon that knows. One that is gone was on or off, and cannot be asked.
        if !snapshot.usb.can {
            return Vec::new();
        }
        let answers = snapshot.engine.is_some();
        let control: AnyElement = match answers {
            false => div().into_any_element(),
            true => toggle("usb", TITLE, on, Colors::get(cx))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.ask(Action::WantUsb(!on), cx);
                }))
                .into_any_element(),
        };
        let text = "For a board such as an ESP32 or an Arduino, and for USB serial adapters. Only \
                    serial ports: flash drives, cameras and other USB devices stay with this Mac. \
                    You choose which under Serial Ports in the sidebar. While Linux has one, \
                    hideCore does not go to sleep.";
        self.row(TITLE, text, None, control, cx)
            .into_iter()
            .collect()
    }
}
