//! The parts that the settings are in, chosen in a list beside them, as in hideTerm's and
//! hideGit's.

use gpui::{ClickEvent, Context, Div, FontWeight, Role, div, prelude::*, px};

use super::{SEARCH_HINT, Settings, SettingsEvent};
use crate::icons::{Icon, icon};
use crate::scroll_bar;
use crate::theme::Colors;
use crate::widgets::pressable;

/// With less room than this for the settings, the list has icons only.
const ROOM_FOR_TITLES: f32 = 660.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    #[default]
    General,
    Resources,
    Docker,
    Network,
    Folders,
    Machines,
    Kubernetes,
    Computers,
    Notifications,
    Updates,
}

impl Part {
    pub const ALL: [Self; 10] = [
        Self::General,
        Self::Resources,
        Self::Docker,
        Self::Network,
        Self::Folders,
        Self::Machines,
        Self::Kubernetes,
        Self::Computers,
        Self::Notifications,
        Self::Updates,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Resources => "Resources",
            Self::Docker => "Docker",
            Self::Network => "Network",
            // Messages of the engine send people to this one by its name.
            Self::Folders => "Shared folders",
            Self::Machines => "Linux machines",
            Self::Kubernetes => "Kubernetes",
            Self::Computers => "Other computers",
            Self::Notifications => "Notifications",
            Self::Updates => "Updates",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::General => "How the app looks and starts, and where shells open.",
            Self::Resources => "What hideCore may use of this computer, and when it gives it back.",
            Self::Docker => "Where the docker command goes.",
            Self::Network => "Names for containers, HTTPS, and the certificates they trust.",
            Self::Folders => "What containers see of your folders, and what is kept fast for them.",
            Self::Machines => "What Linux machines may use of this computer.",
            Self::Kubernetes => "A cluster on the same Docker, off until you want it.",
            Self::Computers => "The Docker of a server, in this app.",
            Self::Notifications => "What you hear of while you look at something else.",
            Self::Updates => "New versions of hideCore.",
        }
    }

    pub(super) fn render_head(self, colors: Colors) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title()),
            )
            .child(div().text_sm().text_color(colors.muted).child(self.about()))
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Settings,
            Self::Resources => Icon::Processor,
            Self::Docker => Icon::Container,
            Self::Network => Icon::Network,
            Self::Folders => Icon::Folder,
            Self::Machines => Icon::Machine,
            Self::Kubernetes => Icon::Pod,
            Self::Computers => Icon::Laptop,
            Self::Notifications => Icon::Bell,
            Self::Updates => Icon::Restart,
        }
    }
}

impl Settings {
    /// Shows this part, and ends a search.
    pub fn show_part(&mut self, part: Part, cx: &mut Context<Self>) {
        self.part = part;
        if !self.filter.is_empty() {
            self.filter.clear();
            cx.emit(SettingsEvent::SearchFor(SEARCH_HINT));
        }
        scroll_bar::to_top(&self.scroll);
        cx.notify();
    }

    /// The list of those that are `there`: while the user searches, the ones with something
    /// that was found, and none of them is open.
    pub(super) fn render_parts(
        &self,
        there: &[Part],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let with_titles = self.room >= ROOM_FOR_TITLES;
        let rows: Vec<_> = there
            .iter()
            .map(|&part| {
                let open = part == self.part && self.filter.is_empty();
                let title = part.title();
                pressable(("settings-part", part as usize), title, colors)
                    .role(Role::Tab)
                    .aria_selected(open)
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2p5()
                    .rounded_md()
                    .text_sm()
                    .when(open, |row| row.bg(colors.hover))
                    .when(!open, |row| {
                        row.hover(|row| row.bg(colors.hover.opacity(0.5)))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.show_part(part, cx);
                    }))
                    .child(icon(
                        part.icon(),
                        px(14.),
                        if open { colors.accent } else { colors.muted },
                    ))
                    .when(with_titles, |row| {
                        row.child(div().min_w_0().truncate().child(title))
                    })
            })
            .collect();
        div()
            .id("settings-parts")
            .role(Role::TabList)
            .aria_label("Settings")
            .flex_none()
            .when(with_titles, |list| list.w(px(180.)))
            .h_full()
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap_0p5()
            .border_r_1()
            .border_color(colors.border)
            .children(rows)
    }
}
