//! Pictures of the app for the website and the README, drawn by the app itself: nothing
//! else of the screen is in them, and it need not be in front. Only with the feature
//! `pictures`; `scripts/pictures.sh` runs it.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{AsyncApp, Context, Window, WindowAppearance};
use hidecore_client::builds::Build;
use image::{Rgba, RgbaImage};

use super::{MainWindow, Section};
use crate::chrome;
use crate::settings::Part;
use crate::theme::Colors;

/// The folder they go to. Without it the app is as always.
const FOLDER: &str = "HIDECORE_PICTURES";

/// Opened, it is the first page, over the section.
const WELCOME: &str = "welcome";

/// Opened, it is the section's form, filled in.
const FORM: &str = "form";

/// What a picture shows: its name, the section, what is open in it, and for how long
/// to look before.
const PICTURES: [(&str, Section, Option<&str>, u64); 13] = [
    ("welcome", Section::Projects, Some(WELCOME), 2),
    ("projects", Section::Projects, Some("shop"), 3),
    ("containers", Section::Containers, None, 2),
    ("container", Section::Containers, Some("shop-api-1"), 4),
    ("run", Section::Containers, Some(FORM), 2),
    ("images", Section::Images, None, 2),
    ("volumes", Section::Volumes, None, 3),
    ("builds", Section::Builds, Some("shop-api"), 3),
    // With an example in the cluster.
    ("pods", Section::Pods, Some("db-0"), 4),
    ("services", Section::Services, Some("web"), 3),
    ("machines", Section::Machines, Some("ubuntu"), 3),
    // Its curves need a while.
    ("activity", Section::Activity, None, 45),
    ("settings", Section::Settings, Some("Resources"), 2),
];

pub fn take(window: &Window, cx: &mut Context<MainWindow>) {
    let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) else {
        return;
    };
    cx.spawn_in(window, async move |this, cx| {
        // The first news of the engine.
        wait(5, cx).await;
        for (suffix, appearance) in [
            ("", WindowAppearance::Dark),
            ("-light", WindowAppearance::Light),
        ] {
            for (name, section, open, seconds) in PICTURES {
                // The cluster is asked only while a page of it shows.
                if Section::OF_THE_CLUSTER.contains(&section) {
                    let _ = this.update(cx, |this, cx| this.select(section, cx));
                    wait(3, cx).await;
                }
                let shown = this.update_in(cx, |this, window, cx| {
                    cx.set_global(Colors::of(appearance));
                    this.show(section, open, window, cx);
                });
                if shown.is_err() {
                    return;
                }
                wait(seconds, cx).await;
                let file = folder.join(format!("{name}{suffix}.png"));
                let taken = cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                });
                let saved = taken.and_then(|picture| picture).and_then(|mut picture| {
                    frame(&mut picture);
                    Ok(picture.save(&file)?)
                });
                match saved {
                    Ok(()) => println!("{}", file.display()),
                    Err(error) => eprintln!("{}: {error}", file.display()),
                }
            }
        }
        let _ = cx.update(|_, cx| cx.quit());
    })
    .detach();
}

/// Draws what macOS adds to the window, which the app has no part in: the three buttons,
/// where the app puts them, and the corners.
fn frame(picture: &mut RgbaImage) {
    const BUTTONS: [[u8; 3]; 3] = [[0xff, 0x5f, 0x57], [0xfe, 0xbc, 0x2e], [0x28, 0xc8, 0x40]];
    let (width, height) = picture.dimensions();
    let scale = width as f32 / super::SIZE.0;
    let (across, down) = (width as f32, height as f32);
    let corner = 10. * scale;
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        for (index, color) in BUTTONS.iter().enumerate() {
            let left = chrome::TRAFFIC_LIGHTS.0 + 7. + 20. * index as f32;
            let away = (x - left * scale).hypot(y - chrome::BAR_HEIGHT / 2. * scale);
            let much = (6. * scale - away + 0.5).clamp(0., 1.);
            for (channel, wanted) in pixel.0.iter_mut().zip(color) {
                *channel = (f32::from(*channel) * (1. - much) + f32::from(*wanted) * much) as u8;
            }
        }
        // How far inside the square of a corner, from its curve's middle.
        let beyond = |at: f32, all: f32| (corner - at).max(at - (all - corner)).max(0.);
        let away = beyond(x, across).hypot(beyond(y, down));
        let Rgba([.., alpha]) = pixel;
        *alpha = ((corner - away + 0.5).clamp(0., 1.) * 255.) as u8;
    }
}

async fn wait(seconds: u64, cx: &AsyncApp) {
    let timer = cx.background_executor().timer(Duration::from_secs(seconds));
    timer.await;
}

impl MainWindow {
    fn show(
        &mut self,
        section: Section,
        open: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(section, cx);
        self.welcoming = open == Some(WELCOME);
        if self.welcoming {
            return;
        }
        let Some(name) = open else { return };
        let snapshot = self.here.store.read(cx).snapshot();
        let container = snapshot.containers.iter().find(|one| one.name == name);
        let id = container.map_or(name, |container| &container.id).to_owned();
        let of_image = |build: &&Build| build.images.iter().any(|image| image.contains(name));
        let build = snapshot.builds.iter().find(of_image);
        match section {
            Section::Settings => {
                let part = Part::ALL.into_iter().find(|part| part.title() == name);
                if let Some(part) = part {
                    self.settings
                        .update(cx, |settings, cx| settings.show_part(part, cx));
                }
            }
            Section::Projects => self
                .here
                .projects
                .update(cx, |list, cx| list.select(id, window, cx)),
            Section::Containers => self.here.containers.update(cx, |list, cx| {
                if name == FORM {
                    let form = list.make(window, cx);
                    form.update(cx, |form, cx| form.show_example(window, cx));
                } else {
                    list.select(id, window, cx);
                }
            }),
            Section::Builds => {
                if let Some(id) = build.map(|build| build.id.clone()) {
                    self.here
                        .builds
                        .update(cx, |list, cx| list.select(id, window, cx));
                }
            }
            Section::Pods => {
                let mut pods = snapshot.cluster.pods.iter();
                if let Some(id) = pods.find(|pod| pod.name == name).map(|pod| pod.id.clone()) {
                    self.pods.update(cx, |list, cx| list.select(id, window, cx));
                }
            }
            Section::Services => {
                let mut services = snapshot.cluster.services.iter();
                let service = services.find(|service| service.name == name);
                if let Some(id) = service.map(|service| service.id.clone()) {
                    self.services
                        .update(cx, |list, cx| list.select(id, window, cx));
                }
            }
            Section::Machines => self
                .machines
                .update(cx, |list, cx| list.select(id, window, cx)),
            _ => {}
        }
    }
}
