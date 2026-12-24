//! Whole updates, right and wrong, of an app that is only a folder. The
//! exchange of two folders is the system's own.
#![cfg(unix)]

use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use hidecore_update::testing::{Fake, Server, updater};
use hidecore_update::{Failure, Ready, Release, Updater, Version};

const WAITING: &str = ".hideCore.app.update";

struct World {
    folder: tempfile::TempDir,
    server: Server,
    platform: Fake,
    updater: Updater,
}

impl World {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (server, platform) = (Server::start(), Fake::default());
        server.publish("0.2.0", 300_000);
        let updater = updater(folder.path(), "0.1.0", server.feed(), &platform);
        Self {
            folder,
            server,
            platform,
            updater,
        }
    }

    /// One whose update is ready, with nothing written down yet.
    fn ready() -> (Self, Ready) {
        let world = Self::new();
        let ready = world.prepare().unwrap();
        world.done();
        (world, ready)
    }

    fn release(&self) -> Release {
        self.updater.look().unwrap().expect("a newer one")
    }

    fn prepare(&self) -> io::Result<Ready> {
        let never = AtomicBool::new(false);
        self.updater.prepare(&self.release(), &never, &mut |_| {})
    }

    /// The version in the app's place, and what is beside it.
    fn state(&self) -> (String, Vec<String>) {
        let version = fs::read_to_string(self.folder.path().join("hideCore.app/version"));
        let mut beside: Vec<_> = fs::read_dir(self.folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "hideCore.app")
            .collect();
        beside.sort();
        (version.expect("there is always an app"), beside)
    }

    /// What was asked of the system since the last time.
    fn done(&self) -> Vec<String> {
        std::mem::take(&mut *self.platform.done.lock().unwrap())
    }

    fn fail(&self, at: &'static str) {
        *self.platform.fails.lock().unwrap() = Some(at);
    }
}

fn state(version: &str, beside: &[&str]) -> (String, Vec<String>) {
    let beside = beside.iter().map(|name| (*name).to_owned());
    (version.to_owned(), beside.collect())
}

#[test]
fn an_update() {
    let world = World::new();
    let release = world.release();
    assert!(release.page.ends_with("/page"));
    let mut seen = Vec::new();
    let never = AtomicBool::new(false);
    let ready = world
        .updater
        .prepare(&release, &never, &mut |bytes| seen.push(bytes))
        .unwrap();
    let size = release.package.unwrap().size;
    assert!(seen.is_sorted() && seen.len() > 1 && seen.last() == Some(&size));
    // Nothing stopped yet, and the package is gone.
    assert_eq!(world.done(), ["unpack 0.2.0", "check 0.2.0"]);
    assert_eq!(world.state(), state("0.1.0", &[WAITING]));

    world.updater.apply(&ready).unwrap();
    assert_eq!(world.done(), ["check 0.2.0", "stop 0.1.0", "open 0.2.0"]);
    assert_eq!(world.state(), state("0.2.0", &[WAITING]));

    // The new app, as it starts.
    let feed = world.server.feed();
    let new = updater(world.folder.path(), "0.2.0", feed, &world.platform);
    new.clean();
    assert_eq!(world.state(), state("0.2.0", &[]));
    assert_eq!(new.look().unwrap(), None);
}

#[test]
fn no_release_to_find() {
    let world = World::new();
    world.server.serve("/latest", 404, Vec::new());
    assert_eq!(world.updater.look().unwrap(), None, "none was made yet");
    for (status, body) in [(500, ""), (403, "{}"), (200, "<html>")] {
        world.server.serve("/latest", status, body.into());
        assert!(world.updater.look().is_err(), "{status}");
    }
}

#[test]
fn a_download_that_is_not_what_was_published() {
    let world = World::new();
    let release = world.release();
    let size = usize::try_from(release.package.as_ref().unwrap().size).unwrap();
    let never = AtomicBool::new(false);
    for (status, body, why) in [
        (200, vec![b'x'; size], "checksum"),
        (200, vec![b'x'; size - 1], "cut short"),
        (200, vec![b'x'; size + 1], "larger"),
        (503, Vec::new(), "503"),
    ] {
        world.server.serve("/package", status, body);
        let result = world.updater.prepare(&release, &never, &mut |_| {});
        let error = result.unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert_eq!(world.state(), state("0.1.0", &[]));
        assert!(world.done().is_empty(), "never unpacked");
    }
}

#[test]
fn a_package_that_is_not_right_inside() {
    let world = World::new();
    for at in ["unpack", "check"] {
        world.fail(at);
        assert!(world.prepare().is_err());
        assert_eq!(world.state(), state("0.1.0", &[]), "{at}");
    }
}

#[test]
fn an_app_that_cannot_replace_itself() {
    let world = World::new();
    *world.platform.obstacle.lock().unwrap() = Some("a development build".into());
    let error = world.prepare().unwrap_err().to_string();
    assert_eq!(error, "a development build");
    assert!(world.done().is_empty());
}

#[test]
fn given_up() {
    let world = World::new();
    let cancel = AtomicBool::new(false);
    let result = world.updater.prepare(&world.release(), &cancel, &mut |_| {
        cancel.store(true, Ordering::Relaxed);
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(world.state(), state("0.1.0", &[]));
    world.prepare().expect("and again");
}

#[test]
fn what_changed_while_it_waited_stops_nothing() {
    let (world, ready) = World::ready();
    fs::write(world.folder.path().join(WAITING).join("version"), "6.6.6").unwrap();
    assert!(matches!(world.updater.apply(&ready), Err(Failure::Kept(_))));
    assert_eq!(world.done(), ["check 6.6.6"]);
    assert_eq!(world.state().0, "0.1.0");
}

#[test]
fn wrong_settings_stop_nothing_and_it_goes_on_once_they_are_right() {
    let (world, ready) = World::ready();
    world.fail("settings");
    assert!(matches!(
        world.updater.apply(&ready),
        Err(Failure::NotYet(_))
    ));
    assert_eq!(world.done(), [""; 0]);
    assert_eq!(world.state(), state("0.1.0", &[WAITING]));
    *world.platform.fails.lock().unwrap() = None;
    world.updater.apply(&ready).unwrap();
    assert_eq!(world.state().0, "0.2.0");
}

#[test]
fn an_engine_that_does_not_stop_is_started_again() {
    let (world, ready) = World::ready();
    world.fail("stop");
    assert!(matches!(world.updater.apply(&ready), Err(Failure::Kept(_))));
    assert_eq!(world.done(), ["check 0.2.0", "stop 0.1.0", "start 0.1.0"]);
    assert_eq!(world.state().0, "0.1.0");
}

#[test]
fn a_new_app_that_does_not_open_is_there() {
    let (world, ready) = World::ready();
    world.fail("open");
    let result = world.updater.apply(&ready);
    assert!(matches!(result, Err(Failure::Replaced(_))));
    assert_eq!(world.state().0, "0.2.0");
}

/// Whoever looks finds one whole app or the other, at every moment.
#[test]
fn never_without_an_app() {
    let (world, _) = World::ready();
    let app = world.folder.path().join("hideCore.app/version");
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let looking = scope.spawn(|| {
            let mut looks = 0;
            while !over.load(Ordering::Relaxed) {
                let version = fs::read_to_string(&app).expect("there is always an app");
                assert!(["0.1.0", "0.2.0"].contains(&&*version), "{version}");
                looks += 1;
            }
            looks
        });
        // Back and forth: what waits is the other one each time.
        for round in 0..200 {
            let version = Version::new(0, if round % 2 == 0 { 2 } else { 1 }, 0);
            world.updater.apply(&Ready { version }).unwrap();
        }
        over.store(true, Ordering::Relaxed);
        assert!(looking.join().unwrap() > 0);
    });
}
