//! What the next app knows of an update that did not end well.

use std::fs;
use std::path::Path;

use hidecore_update::testing::{Fake, Server, updater};
use hidecore_update::{Failure, Ready, Unfinished, Updater, Version};

const MARK: &str = "unfinished-update";

/// The app of `version` as it opens, with a server that has 0.2.0.
fn opened(folder: &Path, version: &str, server: &Server, platform: &Fake) -> Updater {
    let app = updater(folder, version, server.feed(), platform);
    app.clean();
    app
}

fn world() -> (tempfile::TempDir, Server, Fake) {
    let server = Server::start();
    server.publish("0.2.0", 1_000);
    (tempfile::tempdir().unwrap(), server, Fake::default())
}

fn said(updater: &Updater) -> Option<String> {
    updater.unfinished().map(|update| update.to_string())
}

/// With 0.2.0 waiting beside the app, as a download leaves it.
fn update(folder: &Path, updater: &Updater) -> Result<(), Failure> {
    let waiting = folder.join(".hideCore.app.update");
    fs::create_dir_all(&waiting).unwrap();
    fs::write(waiting.join("version"), "0.2.0").unwrap();
    updater.apply(&Ready {
        version: Version::new(0, 2, 0),
    })
}

#[test]
fn one_that_failed_says_why_until_the_user_knows() {
    let (folder, server, platform) = world();
    let app = opened(folder.path(), "0.1.0", &server, &platform);
    assert_eq!(said(&app), None);
    for (at, why) in [("stop", "could not stop"), ("check", "could not check")] {
        *platform.fails.lock().unwrap() = Some(at);
        assert!(matches!(update(folder.path(), &app), Err(Failure::Kept(_))));
        *platform.fails.lock().unwrap() = None;
        let text = format!("hideCore 0.2.0 could not be installed: {why}.");
        assert_eq!(said(&app).as_deref(), Some(&*text));
        // The app was closed, and once more before anybody looked.
        for _ in 0..2 {
            let next = opened(folder.path(), "0.1.0", &server, &platform);
            assert_eq!(said(&next).as_deref(), Some(&*text));
        }
    }
    app.forget();
    assert_eq!(said(&app), None);
}

#[test]
fn settings_that_are_wrong_are_no_update_that_failed() {
    let (folder, server, platform) = world();
    let app = opened(folder.path(), "0.1.0", &server, &platform);
    *platform.fails.lock().unwrap() = Some("settings");
    assert!(matches!(
        update(folder.path(), &app),
        Err(Failure::NotYet(_))
    ));
    assert_eq!(said(&app), None);
}

#[test]
#[cfg(unix)]
fn one_that_went_well_leaves_nothing() {
    let (folder, server, platform) = world();
    let app = opened(folder.path(), "0.1.0", &server, &platform);
    fs::write(folder.path().join(MARK), "0.1.0\n0.2.0\nan older reason").unwrap();
    update(folder.path(), &app).unwrap();
    assert!(!folder.path().join(MARK).exists());
}

/// Nobody was left to write the reason: a computer that went off.
#[test]
fn one_that_was_cut_short() {
    let (folder, server, platform) = world();
    let mark = folder.path().join(MARK);
    fs::write(&mark, "0.1.0\n0.2.0\n").unwrap();
    let app = opened(folder.path(), "0.1.0", &server, &platform);
    let text = "The update to hideCore 0.2.0 did not finish.";
    assert_eq!(said(&app).as_deref(), Some(text));

    // The new one is there: whole, where that happens in one step.
    let new = opened(folder.path(), "0.2.0", &server, &platform);
    assert_eq!(said(&new), None);
    assert!(!mark.exists());

    // Elsewhere its installer would have taken the mark away.
    fs::write(&mark, "0.1.0\n0.2.0\n").unwrap();
    let platform = Fake {
        tells_its_end: true,
        ..platform
    };
    let part = opened(folder.path(), "0.2.0", &server, &platform);
    assert_eq!(said(&part).as_deref(), Some(text));
    assert_eq!(part.look().unwrap(), None);
    let again = part.look_again(&part.unfinished().unwrap()).unwrap();
    assert_eq!(again.unwrap().version, Version::new(0, 2, 0));
}

/// The app has the new number already, and other parts are the old ones.
#[test]
fn one_that_was_cut_twice_is_still_brought_whole() {
    let (folder, server, platform) = world();
    let platform = Fake {
        tells_its_end: true,
        ..platform
    };
    let mark = folder.path().join(MARK);
    fs::write(&mark, "0.1.0\n0.2.0\n").unwrap();
    let part = opened(folder.path(), "0.2.0", &server, &platform);
    *platform.fails.lock().unwrap() = Some("stop");
    assert!(update(folder.path(), &part).is_err());
    let next = opened(folder.path(), "0.2.0", &server, &platform);
    let again = next.look_again(&next.unfinished().unwrap()).unwrap();
    assert_eq!(again.unwrap().version, Version::new(0, 2, 0));

    // A newer one was tried in its place, and the app is still the one in between.
    fs::write(&mark, "0.1.0\n0.3.0\n").unwrap();
    let next = opened(folder.path(), "0.2.0", &server, &platform);
    assert_eq!(next.unfinished().unwrap().from, Version::new(0, 1, 0));
}

#[test]
fn another_version_that_came_by_hand_ends_it() {
    let (folder, server, platform) = world();
    let mark = folder.path().join(MARK);
    fs::write(&mark, "0.1.0\n0.2.0\nno room").unwrap();
    let app = opened(folder.path(), "0.1.5", &server, &platform);
    assert_eq!(app.unfinished(), None::<Unfinished>);
    assert!(!mark.exists());
}
