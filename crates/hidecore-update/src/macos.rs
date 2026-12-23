//! hideCore.app: a bundle in a disk image, signed with a Developer ID, whose
//! daemon is a launch agent (ADR 0013).

use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use hidecore_client::control::Client;
use hidecore_core::paths::Paths;
use semver::Version;

use crate::{Platform, Updater, release};

struct Mac;

pub(crate) fn updater() -> Option<Updater> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))?;
    Some(Updater::new(
        Box::new(Mac),
        app.to_path_buf(),
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate's version is one"),
        release::LATEST.to_owned(),
        Paths::current()?.data_dir.join("update"),
    ))
}

/// Runs a program to its end. What it said is in the error.
fn run(command: &mut Command) -> io::Result<String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command.output()?;
    if output.status.success() {
        // `codesign` tells what it knows on the standard error.
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        return Ok(text);
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim().trim_start_matches("hidecore: ");
    Err(io::Error::other(match text {
        "" => format!("{name} failed, {}", output.status),
        text => text.to_owned(),
    }))
}

/// Who signed an app, and as what.
#[derive(Debug, PartialEq, Eq)]
struct Signer {
    identifier: String,
    team: String,
}

impl Signer {
    /// `None` for an app signed by nobody in particular, as local builds are.
    fn of(app: &Path) -> io::Result<Option<Self>> {
        let text = run(Command::new("/usr/bin/codesign")
            .args(["--display", "--verbose=2"])
            .arg(app))?;
        Ok(Self::read(&text))
    }

    fn read(text: &str) -> Option<Self> {
        let value = |name: &str| {
            let value = text.lines().find_map(|line| line.strip_prefix(name))?;
            // They go into a requirement, between quotes.
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
            (!value.is_empty() && value.chars().all(plain)).then(|| value.to_owned())
        };
        Some(Self {
            identifier: value("Identifier=")?,
            team: value("TeamIdentifier=")?,
        })
    }

    /// What an app has to be to come from the same one: signed with a
    /// certificate that Apple gave this team for apps outside its store.
    fn requirement(&self) -> String {
        format!(
            "=anchor apple generic and identifier \"{}\" \
             and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
             and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
             and certificate leaf[subject.OU] = \"{}\"",
            self.identifier, self.team
        )
    }
}

fn hidecore(app: &Path, what: &str) -> io::Result<()> {
    run(Command::new(app.join("Contents/MacOS/hidecore")).arg(what)).map(drop)
}

impl Platform for Mac {
    fn package(&self) -> &str {
        "-macos-universal.dmg"
    }

    fn obstacle(&self, app: &Path) -> Option<String> {
        // Where macOS runs an app that was opened before it was moved out of
        // where it was downloaded to.
        if app
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
        {
            return Some("move hideCore to the Applications folder first".into());
        }
        let folder = app.parent()?;
        let probe = folder.join(format!(".hidecore-{}", std::process::id()));
        if fs::create_dir(&probe).is_err() {
            return Some(format!("you cannot change what is in {}", folder.display()));
        }
        let _ = fs::remove_dir(&probe);
        match Signer::of(app) {
            Ok(Some(_)) => None,
            Ok(None) => Some("this is a development build".into()),
            Err(error) => Some(error.to_string()),
        }
    }

    fn unpack(&self, package: &Path, new: &Path) -> io::Result<()> {
        let mount = package.with_extension("mount");
        fs::create_dir_all(&mount)?;
        run(Command::new("/usr/bin/hdiutil")
            .args(["attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint"])
            .arg(&mount)
            .arg(package))?;
        let copied = run(Command::new("/usr/bin/ditto")
            .arg(mount.join("hideCore.app"))
            .arg(new));
        let detach = |more: &[&str]| {
            run(Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet"])
                .args(more)
                .arg(&mount))
        };
        // Something may still look at the image, such as Spotlight.
        let _ = detach(&[]).or_else(|_| detach(&["-force"]));
        copied.map(drop)
    }

    fn check(&self, app: &Path, new: &Path, version: &Version) -> io::Result<()> {
        let signer = Signer::of(app)?
            .ok_or_else(|| io::Error::other("this hideCore has no signature to compare with"))?;
        run(Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict", "-R"])
            .arg(signer.requirement())
            .arg(new))
        .map_err(|error| {
            io::Error::other(format!("it is not signed as this hideCore is: {error}"))
        })?;
        let found = run(Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
            .arg(new.join("Contents/Info.plist")))?;
        if found.trim() != version.to_string() {
            return Err(io::Error::other(format!(
                "it says it is {}, and not {version}",
                found.trim()
            )));
        }
        Ok(())
    }

    fn stop(&self, app: &Path) -> io::Result<()> {
        // It unregisters the agent and waits for the daemon to be gone.
        hidecore(app, "stop")?;
        let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
        if Client::connect(&paths.control_socket)?.is_some() {
            return Err(io::Error::other(
                "a hidecored that was started by hand still runs: stop it first",
            ));
        }
        Ok(())
    }

    fn start(&self, app: &Path) -> io::Result<()> {
        hidecore(app, "start")
    }

    fn open(&self, app: &Path) -> io::Result<()> {
        once_gone(std::process::id(), "/usr/bin/open", app)
    }
}

/// Has `opener` open `app` as soon as the process `pid` is gone. While this app runs,
/// macOS would only bring it forward, or give a second one an icon of its own in the Dock,
/// beside the one that the user keeps there.
fn once_gone(pid: u32, opener: &str, app: &Path) -> io::Result<()> {
    const WAIT: &str = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; exec "$2" "$3""#;
    Command::new("/bin/sh")
        .args(["-c", WAIT, "sh", &pid.to_string(), opener])
        .arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // What ends with this app does not end it.
        .process_group(0)
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn the_new_app_opens_once_the_old_one_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("an app's name");
        let mut old = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        once_gone(old.id(), "/usr/bin/touch", &app).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(!app.exists());
        old.kill().unwrap();
        old.wait().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !app.exists() {
            assert!(Instant::now() < end, "nothing opened it");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn who_signed_an_app() {
        let signed = "Executable=/Applications/hideCore.app/Contents/MacOS/hidecore-ui\n\
                      Identifier=io.github.youhide.hidecore\nFormat=app bundle\n\
                      TeamIdentifier=ABCDE12345\n";
        let signer = Signer::read(signed).unwrap();
        assert_eq!(signer.team, "ABCDE12345");
        assert!(
            signer
                .requirement()
                .contains("leaf[subject.OU] = \"ABCDE12345\"")
        );
        // An ad hoc signature.
        assert_eq!(Signer::read("Identifier=x\nTeamIdentifier=not set\n"), None);
        assert_eq!(
            Signer::read("Identifier=a\" or \"\nTeamIdentifier=A\n"),
            None
        );
    }

    #[test]
    fn a_local_build_does_not_replace_itself() {
        let app = Path::new("/System/Applications/Calculator.app");
        assert!(Mac.obstacle(app).is_some());
    }
}
