//! Opens the new app once the old one is gone. While the old one runs, macOS would only
//! bring it forward, or give a second one an icon of its own in the Dock, beside the one
//! that the user keeps there.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// How often to look whether the app is gone, ten times a second: for ten minutes. The app
/// asks to quit for less, and then has the user do it.
pub const LOOKS: u32 = 6000;

/// How often to try to open the new app, a second apart: nobody is left to do it.
const TRIES: u32 = 5;

const SCRIPT: &str = r#"
# As every line of that log.
say() {
    zone=$(date +%z)
    echo "$(date '+%Y-%m-%d %H:%M:%S')${zone%??}:${zone#???} hidecore: $1" >&2
}
looks=0
while kill -0 "$1" 2>/dev/null; do
    if [ "$looks" -ge "$4" ]; then
        say "hideCore was updated and did not quit: quit it and open it again"
        exit 1
    fi
    looks=$((looks + 1))
    sleep 0.1
done
tries=0
until "$2" "$3"; do
    tries=$((tries + 1))
    if [ "$tries" -ge "$5" ]; then
        say "hideCore was updated and could not be opened again: open it"
        exit 1
    fi
    sleep 1
done
"#;

/// Has `opener` open `app` as soon as the process `pid` is gone. This returns at once:
/// what goes wrong later is in `log`.
pub fn once_gone(pid: u32, looks: u32, opener: &str, app: &Path, log: &Path) -> io::Result<()> {
    Command::new("/bin/sh")
        .args(["-c", SCRIPT, "sh", &pid.to_string(), opener])
        .arg(app)
        .args([looks.to_string(), TRIES.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // The update does not depend on it.
        .stderr(open_log(log).map_or_else(|_| Stdio::null(), Stdio::from))
        // What ends with this app does not end it.
        .process_group(0)
        .spawn()
        .map(drop)
}

fn open_log(log: &Path) -> io::Result<fs::File> {
    if let Some(folder) = log.parent() {
        fs::create_dir_all(folder)?;
    }
    OpenOptions::new().create(true).append(true).open(log)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::Child;
    use std::time::{Duration, Instant};

    use super::*;

    /// An old app, and an opener that fails as often as asked before it opens.
    struct Trial {
        folder: tempfile::TempDir,
        old: Child,
    }

    impl Trial {
        fn new(looks: u32, failures: u32) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let old = Command::new("/bin/sleep").arg("60").spawn().unwrap();
            let trial = Self { folder, old };
            let opener = trial.path("opener");
            let script = format!(
                "#!/bin/sh\necho >> '{tried}'\n[ $(wc -l < '{tried}') -gt {failures} ] && touch \"$1\"\n",
                tried = trial.path("tried").display()
            );
            fs::write(&opener, script).unwrap();
            fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
            let (app, log) = (trial.path("an app's name"), trial.path("logs/log"));
            once_gone(trial.old.id(), looks, opener.to_str().unwrap(), &app, &log).unwrap();
            trial
        }

        fn path(&self, name: &str) -> PathBuf {
            self.folder.path().join(name)
        }

        fn is_open(&self) -> bool {
            self.path("an app's name").exists()
        }

        fn log(&self) -> String {
            fs::read_to_string(self.path("logs/log")).unwrap_or_default()
        }

        fn quit(&mut self) {
            self.old.kill().unwrap();
            self.old.wait().unwrap();
        }
    }

    impl Drop for Trial {
        fn drop(&mut self) {
            let _ = self.old.kill();
            let _ = self.old.wait();
        }
    }

    fn wait(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn the_new_app_opens_once_the_old_one_is_gone() {
        let mut trial = Trial::new(LOOKS, 0);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!trial.is_open());
        trial.quit();
        wait("nothing opened it", || trial.is_open());
        assert_eq!(trial.log(), "");
    }

    #[test]
    fn it_is_tried_again_if_it_does_not_open() {
        let mut trial = Trial::new(LOOKS, 2);
        trial.quit();
        wait("nothing opened it", || trial.is_open());
        assert_eq!(trial.log(), "");
    }

    #[test]
    fn it_gives_up_and_says_so() {
        let mut never_opens = Trial::new(LOOKS, u32::MAX);
        never_opens.quit();
        let never_quits = Trial::new(3, 0);
        wait("no word of the first", || {
            never_opens.log().contains("could not be opened")
        });
        wait("no word of the second", || {
            never_quits.log().contains("did not quit")
        });
        assert!(!never_opens.is_open() && !never_quits.is_open());
    }
}
