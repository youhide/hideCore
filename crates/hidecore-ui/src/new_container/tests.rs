//! The containers' page: its menu, and its forms by the mouse and by the keyboard.

use std::sync::Arc;

use gpui::{
    Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, WindowAppearance,
    point, size,
};
use hidecore_client::live::Snapshot;
use hidecore_client::model::{ContainerState, Image, Network, Port};
use hidecore_core::model::EngineState;

use super::*;
use crate::list::{self, List, ListEvent, Page};
use crate::menu;

const HIGH: f32 = 1100.;

fn container(name: &str, state: ContainerState) -> Container {
    Container {
        id: format!("{name}-id"),
        name: name.into(),
        image: "nginx".into(),
        image_id: "nginx-id".into(),
        state,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: Vec::new(),
        networks: vec!["bridge".into()],
        labels: Default::default(),
    }
}

/// `db`, which does not run, `lone` and `web`, which publishes two ports and is of the
/// project `shop`.
fn snapshot() -> Snapshot {
    let mut web = container("web", ContainerState::Running);
    web.ports = [(80, 8080), (443, 8443)]
        .map(|(container, host)| Port {
            container,
            protocol: "tcp".into(),
            host: Some(host),
        })
        .into();
    let project = "com.docker.compose.project";
    web.labels.insert(project.into(), "shop".into());
    let mut db = container("db", ContainerState::Exited);
    db.image_id = "gone".into();
    let image = Image {
        id: "nginx-id".into(),
        tags: vec!["nginx:latest".into()],
        size: 0,
        created: 0,
        labels: Default::default(),
    };
    let network = |name: &str| Network {
        id: format!("{name}-id"),
        name: name.into(),
        driver: "bridge".into(),
        subnets: Vec::new(),
        internal: false,
        labels: Default::default(),
    };
    Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        containers: Arc::new(vec![db, container("lone", ContainerState::Running), web]),
        images: Arc::new(vec![image]),
        networks: Arc::new(["bridge", "host", "none", "shop"].map(network).into()),
        ..Snapshot::default()
    }
}

/// The list with what is beside it, as the window has them.
struct Shown {
    list: Entity<List<Containers>>,
    told: Vec<ListEvent>,
    _events: Subscription,
}

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, beside) = self.list.views(cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(list))
            .children(beside.map(|beside| div().w(px(420.)).h_full().child(beside)))
    }
}

fn show(cx: &mut TestAppContext) -> (Entity<Shown>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(Colors::of(WindowAppearance::Dark));
        menu::bind_keys(cx);
        list::bind_keys(cx);
        crate::text_field::bind_keys(cx);
    });
    let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
    let (window, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        let list = cx.new(|cx| List::new(store.clone(), cx));
        Shown {
            _events: cx.subscribe(&list, |this: &mut Shown, _, event: &ListEvent, _| {
                this.told.push(event.clone());
            }),
            list,
            told: Vec::new(),
        }
    });
    window.update(cx, |window, cx| window.list.set_on_screen(true, cx));
    store.update(cx, |store, cx| store.hear_for_a_test(snapshot(), cx));
    cx.simulate_resize(size(px(900.), px(HIGH)));
    cx.run_until_parked();
    (window, cx)
}

fn press(at: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
}

fn press_on(what: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(what).expect(what);
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    press(bounds.center(), MouseButton::Left, cx);
}

/// Opens the menu of a row, counted from 0.
fn menu_of(index: usize, cx: &mut VisualTestContext) {
    let down = 31. + (index as f32 + 0.5) * crate::table::ROW_HEIGHT;
    press(point(px(60.), px(down)), MouseButton::Right, cx);
}

fn form(window: &Entity<Shown>, cx: &mut VisualTestContext) -> Entity<NewContainer> {
    let list = window.read_with(cx, |window, _| window.list.clone());
    let form = cx.update(|window, cx| list.update(cx, |list, cx| list.make(window, cx)));
    cx.run_until_parked();
    form
}

fn problem(form: &Entity<NewContainer>, cx: &VisualTestContext) -> String {
    form.read_with(cx, |form, _| {
        form.problem.clone().unwrap_or_default().into()
    })
}

#[gpui::test]
fn the_menu_leads_to_what_belongs_to_a_container(cx: &mut TestAppContext) {
    let (window, cx) = show(cx);
    menu_of(2, cx);
    press_on("menu: Open in the Browser", cx);
    press_on("menu: https://localhost:8443", cx);
    assert_eq!(cx.opened_url().as_deref(), Some("https://localhost:8443"));

    menu_of(2, cx);
    press_on("menu: Show Project", cx);
    menu_of(2, cx);
    press_on("menu: Show Image", cx);
    let told = window.read_with(cx, |window, _| window.told.clone());
    assert!(
        matches!(&told[..], [ListEvent::Project(name), ListEvent::Image(id)]
        if name == "shop" && id == "nginx-id")
    );

    // What does not run has no pages and cannot be paused, and the image is gone.
    menu_of(0, cx);
    for off in [
        "menu: Pause",
        "menu: Open in the Browser",
        "menu: Show Image",
    ] {
        press_on(off, cx);
        assert!(cx.debug_bounds("menu").is_some(), "{off} did something");
    }
    assert!(cx.debug_bounds("menu: Show Project").is_none());
    cx.simulate_keystrokes("escape");
    assert_eq!(window.read_with(cx, |window, _| window.told.len()), 2);
}

#[gpui::test]
fn another_name_is_asked_for_beside_the_list(cx: &mut TestAppContext) {
    let (_, cx) = show(cx);
    menu_of(1, cx);
    press_on("menu: Rename…", cx);
    // The old one is selected, and typed over.
    cx.simulate_input("alone");
    assert!(cx.debug_bounds("rename").is_some());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("rename").is_some(),
        "there is no engine here"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("rename").is_none());
}

#[gpui::test]
fn the_form_says_what_a_container_gets(cx: &mut TestAppContext) {
    let (window, cx) = show(cx);
    let form = form(&window, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(problem(&form, cx), "It needs an image, such as nginx.");
    cx.simulate_input("nginx:1");
    assert_eq!(problem(&form, cx), "");

    press_on("add-port", cx);
    cx.simulate_input("8080");
    cx.simulate_keystrokes("enter");
    assert!(problem(&form, cx).contains("not a port of the container"));
    form.update_in(cx, |form, window, cx| {
        let second = form.ports[0].fields[1].clone();
        second.update(cx, |second, cx| second.focus(window, cx));
    });
    cx.simulate_input("80");
    // One that nobody fills in is none.
    press_on("add-port", cx);
    press_on("add-variable", cx);
    cx.simulate_input("TOKEN");
    form.update_in(cx, |form, window, cx| {
        let value = form.variables[0].fields[1].clone();
        value.update(cx, |value, cx| value.set_text("a = b ", cx));
        form.add_folder("/srv/site", window, cx);
    });
    cx.simulate_input("/site");
    form.update(cx, |form, _| {
        (form.network, form.restart) = (Some("shop".into()), Restart::OnFailure);
    });
    let asked = form.read_with(cx, |form, cx| form.asked(cx)).unwrap();
    let wanted = Asked {
        name: String::new(),
        image: "nginx:1".into(),
        ports: vec![Published::parse("8080", "80").unwrap()],
        mounts: vec![Mount::parse("/srv/site", "/site", false).unwrap()],
        variables: vec![Variable {
            name: "TOKEN".into(),
            value: "a = b ".into(),
        }],
        network: Some("shop".into()),
        restart: Restart::OnFailure,
    };
    assert_eq!(asked, wanted);

    // What cannot be run stays in the form.
    press_on("run", cx);
    assert!(problem(&form, cx).starts_with("Could not run it: "));
    let after = form.read_with(cx, |form, cx| form.asked(cx)).unwrap();
    assert_eq!(after, wanted);
    press_on("drop Variables", cx);
    let after = form.read_with(cx, |form, cx| form.asked(cx)).unwrap();
    assert!(after.variables.is_empty());
}

#[test]
fn the_engine_has_the_folders_of_its_start() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::for_home(home.path());
    for folder in ["shop", "blog"] {
        std::fs::create_dir(home.path().join(folder)).unwrap();
    }
    let find = |engines: Option<&str>, folder: &str| {
        let folder = home.path().join(folder);
        shared(engines, &paths)
            .unwrap()
            .find(folder.to_str().unwrap())
            .err()
    };
    let only = |folder: &str| format!("[shares]\npaths = ['~/{folder}']\n");
    std::fs::create_dir_all(paths.config_file.parent().unwrap()).unwrap();
    std::fs::write(&paths.config_file, only("blog")).unwrap();

    let before = only("shop");
    assert_eq!(find(Some(&before), "shop"), None);
    let soon = find(Some(&before), "blog").unwrap();
    assert!(
        soon.ends_with("It is shared once hideCore starts again"),
        "{soon}"
    );
    // No engine answers.
    assert_eq!(find(None, "blog"), None);
    let not = find(None, "shop").unwrap();
    assert!(not.contains("not shared"), "{not}");
    // The file is wrong by now.
    std::fs::write(&paths.config_file, "[shares").unwrap();
    assert_eq!(find(Some(&before), "shop"), None);
    assert!(shared(None, &paths).is_none());
}

/// It is a path of the engine, and no folder of this computer.
#[gpui::test]
fn dockers_socket_can_be_given(cx: &mut TestAppContext) {
    const SOCKET: &str = "/var/run/docker.sock";
    let (window, cx) = show(cx);
    let form = form(&window, cx);
    cx.simulate_input("nginx:1");
    form.update_in(cx, |form, window, cx| form.add_folder(SOCKET, window, cx));
    cx.simulate_input(SOCKET);
    press_on("run", cx);
    assert!(problem(&form, cx).starts_with("Could not run it: "));

    let store = cx.new(|cx| Store::for_a_test(snapshot(), cx));
    let web = container("web", ContainerState::Running);
    let (form, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        NewContainer::again(store, &web, window, cx)
    });
    cx.simulate_resize(size(px(420.), px(HIGH)));
    let made_with = Asked {
        name: "web".into(),
        image: "nginx:1".into(),
        mounts: vec![Mount::parse(SOCKET, SOCKET, false).unwrap()],
        ..Asked::default()
    };
    form.update_in(cx, |form, window, cx| {
        let settings = Settings {
            made_with,
            removes_itself: false,
        };
        form.read(Ok(settings), window, cx);
    });
    cx.run_until_parked();
    press_on("run", cx);
    assert!(cx.pending_prompt().is_some(), "{}", problem(&form, cx));
    cx.simulate_prompt_answer("Cancel");
}

#[gpui::test]
fn what_failed_out_of_sight_is_there_to_be_changed(cx: &mut TestAppContext) {
    let (window, cx) = show(cx);
    let asked = Asked {
        image: "nginx:2".into(),
        network: Some("shop".into()),
        ..Asked::default()
    };
    cx.update(|_, cx| {
        let kept = Kept::get(cx);
        kept.put(Which::default(), asked.clone());
        // Another one, and one that was for another computer.
        let web = Which {
            id: Some("web-id".into()),
            ..Which::default()
        };
        let nas = Which {
            computer: Some("nas".into()),
            ..Which::default()
        };
        assert!(kept.take(&web).is_none());
        assert!(kept.take(&nas).is_none());
    });
    let form = form(&window, cx);
    assert_eq!(
        form.read_with(cx, |form, cx| form.asked(cx)).unwrap(),
        asked
    );
    assert!(
        cx.update(|_, cx| Kept::get(cx).take(&Which::default()))
            .is_none()
    );
}

#[gpui::test]
fn making_one_again_begins_with_what_it_has_and_asks(cx: &mut TestAppContext) {
    let (_, cx) = show(cx);
    let store = cx.new(|cx| Store::for_a_test(snapshot(), cx));
    let web = container("web", ContainerState::Running);
    let (form, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        NewContainer::again(store, &web, window, cx)
    });
    cx.simulate_resize(size(px(420.), px(HIGH)));
    let made_with = Asked {
        name: "web".into(),
        image: "nginx:1".into(),
        ports: vec![Published::parse("127.0.0.1:80", "53/udp").unwrap()],
        mounts: vec![Mount::parse("data", "/data", true).unwrap()],
        network: Some("container:db".into()),
        restart: Restart::Always,
        ..Asked::default()
    };
    let settings = |removes_itself| {
        Ok(Settings {
            made_with: made_with.clone(),
            removes_itself,
        })
    };
    form.update_in(cx, |form, window, cx| {
        form.read(settings(false), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        form.read_with(cx, |form, cx| form.asked(cx)).unwrap(),
        made_with
    );
    press_on("run", cx);
    let (question, lost) = cx.pending_prompt().expect("a question");
    assert_eq!(question, "Make web again?");
    assert!(lost.contains("is lost"), "{lost}");
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();

    // One that goes as it stops cannot wait for another.
    form.update_in(cx, |form, window, cx| form.read(settings(true), window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("run").is_none());
}

#[gpui::test]
fn on_another_computer_it_has_volumes_and_no_folder(cx: &mut TestAppContext) {
    let (window, cx) = show(cx);
    let list = window.read_with(cx, |window, _| window.list.clone());
    let store = list.read_with(cx, |list, _| list.store.clone());
    store.update(cx, |store, cx| {
        let far = Some(hidecore_client::live::Far {
            name: "nas".into(),
            connection: hidecore_client::remote::State::Connected,
            seen: None,
        });
        store.hear_for_a_test(Snapshot { far, ..snapshot() }, cx);
    });
    let asked = |from: &str| Asked {
        image: "nginx:2".into(),
        mounts: vec![Mount {
            source: from.into(),
            target: "/data".into(),
            read_only: false,
            name: None,
        }],
        ..Asked::default()
    };
    let nas = Which {
        computer: Some("nas".into()),
        ..Which::default()
    };
    cx.update(|_, cx| Kept::get(cx).put(nas, asked("/home/ana/site")));
    let form = form(&window, cx);
    assert!(cx.debug_bounds("add-volume").is_some());
    assert!(cx.debug_bounds("add-folder").is_none());
    let refused = form.read_with(cx, |form, cx| form.asked(cx)).unwrap_err();
    assert!(refused.contains("only a volume"), "{refused}");
    press_on("run", cx);
    assert!(
        problem(&form, cx).contains("on nas"),
        "{}",
        problem(&form, cx)
    );
}
