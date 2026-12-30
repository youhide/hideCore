//! Whole computers (ADR 0042): virtual machines that start from their own disk and have a
//! screen. Each runs in a program of its own, `hidecore-computer`, which has the machine and
//! its window. The daemon starts that program and hears from it.
//!
//! What there is of one is a folder with its name in [`Paths::computers_dir`]:
//!
//! | File | |
//! |---|---|
//! | [`SETTINGS`] | what it is and what was chosen for it: [`Kept`] |
//! | [`DISK`] | its disk |
//! | [`ENDED`] | how it ended the last time: [`Ended`] |
//! | [`INSTALLER`] | the installer of its system, for as long as that is not installed |
//!
//! Its program keeps the rest there. The two talk on a socket, in the frames of
//! [`crate::protocol`]: the daemon sends an [`Order`], and the program a [`Now`] at once and
//! whenever something changes.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::Paths;

pub const SETTINGS: &str = "computer.json";
pub const DISK: &str = "disk.img";
pub const ENDED: &str = "ended.json";
pub const INSTALLER: &str = "installer.img";

/// Bytes of a new one's disk. It takes only what is on it.
pub const DISK_SIZE: u64 = 64 << 30;

/// The steps one is made in, in order, as [`crate::machine::Progress::Step`] tells them. The
/// last is the first start, which who asked for it asks for.
pub const STEPS: [&str; 3] = ["Getting the system", "Installing it", "Starting it"];

/// Where hideOS says which installers there are, one for each processor.
const HIDEOS: &str = "https://youhide.github.io/hideOS/installer/edge/workstation";

/// The address that says which installer there is for this processor, if hideCore can run it
/// here. Another one can be named in `HIDECORE_HIDEOS`, to try an image.
pub fn feed() -> Option<String> {
    let named = std::env::var("HIDECORE_HIDEOS").ok();
    feed_for(std::env::consts::OS, std::env::consts::ARCH, named)
}

fn feed_for(os: &str, arch: &str, named: Option<String>) -> Option<String> {
    match (os, arch) {
        ("macos", "x86_64" | "aarch64") => {
            Some(named.unwrap_or_else(|| format!("{HIDEOS}-{arch}.json")))
        }
        // Nobody has seen it with KVM yet (ADR 0050).
        ("linux", "x86_64") => named,
        _ => None,
    }
}

/// Whether hideOS can be made here now, or in one sentence why not. `None`: it is not there for
/// computers like this one. It asks the computer, which takes a moment.
pub fn can_make() -> Option<Result<(), String>> {
    feed()?;
    #[cfg(target_os = "linux")]
    if let Err(lacks) = crate::qemu::find() {
        return Some(Err(lacks.to_string()));
    }
    Some(Ok(()))
}

/// One to make.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewComputer {
    pub name: String,
    #[serde(flatten)]
    pub kept: Kept,
}

/// What the user chooses for one. It counts from its next start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    pub cpus: u32,
    /// Bytes. All of it is taken from this computer while it runs.
    pub memory: u64,
    /// Every pixel of the screen, which is slower to draw.
    #[serde(default)]
    pub sharp: bool,
}

/// What is written down of one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// `hideos`.
    pub system: String,
    /// `workstation`.
    pub edition: String,
    pub choices: Choices,
}

impl Kept {
    /// What people call it: `hideOS Workstation`.
    pub fn title(&self) -> String {
        title(&self.system, &self.edition)
    }
}

/// How one is, as its program says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Now {
    /// Its firmware began, or what came after that.
    pub on: bool,
    /// Its window is open.
    pub shown: bool,
    /// It was asked to turn off, and still may.
    pub leaving: bool,
    /// It was asked to turn off, and did not.
    pub stays_on: bool,
    /// Its system is being installed, and so much of 100 is done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installing: Option<u8>,
    /// It has no network, which ended.
    #[serde(skip_serializing_if = "is_false")]
    pub no_network: bool,
    /// It stands still: this computer's disk is full.
    #[serde(skip_serializing_if = "is_false")]
    pub disk_full: bool,
    /// Its window cannot be opened.
    #[serde(skip_serializing_if = "is_false")]
    pub no_window: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// What its user has to know of while it is on. The worst comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trouble {
    Disk,
    Window,
    Network,
}

impl Trouble {
    pub fn text(self) -> &'static str {
        match self {
            Self::Disk => {
                "This computer's disk is full, and it stands still. It goes on by itself once \
                 there is room."
            }
            Self::Window => {
                "Its window cannot be opened here. It runs without one, and can be turned off."
            }
            Self::Network => {
                "It has lost its network. It has one again after it is turned off and started."
            }
        }
    }
}

impl Now {
    pub fn set(&mut self, trouble: Trouble, is: bool) {
        *match trouble {
            Trouble::Disk => &mut self.disk_full,
            Trouble::Window => &mut self.no_window,
            Trouble::Network => &mut self.no_network,
        } = is;
    }

    /// The worst that it is in.
    pub fn trouble(&self) -> Option<Trouble> {
        [
            (self.disk_full, Trouble::Disk),
            (self.no_window, Trouble::Window),
            (self.no_network, Trouble::Network),
        ]
        .into_iter()
        .find_map(|(is, trouble)| is.then_some(trouble))
    }
}

/// One, as clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub name: String,
    #[serde(flatten)]
    pub kept: Kept,
    /// `None`: it is off.
    #[serde(default)]
    pub now: Option<Now>,
    /// Why it ended, if that was not a power-off.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// Opens its window. The daemon starts it for that.
    Show,
    /// Closes its window. It stays on.
    Hide,
    /// Presses its power button.
    TurnOff,
    /// Pulls its plug.
    Cut,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    /// `None`: it turned itself off, or its plug was pulled for the user.
    pub error: Option<String>,
}

impl Paths {
    /// The folder with a folder for each.
    pub fn computers_dir(&self) -> PathBuf {
        self.data_dir.join("computers")
    }

    pub fn computer(&self, name: &str) -> PathBuf {
        self.computers_dir().join(name)
    }

    /// Where its program listens.
    pub fn computer_socket(&self, name: &str) -> PathBuf {
        self.run_dir.join(format!("computer-{name}.sock"))
    }
}

/// What people call it: `hideOS Workstation`.
pub fn title(system: &str, edition: &str) -> String {
    let system = match system {
        "hideos" => "hideOS",
        other => other,
    };
    let mut letters = edition.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    let edition: String = first.chain(letters).collect();
    format!("{system} {edition}").trim_end().to_owned()
}

/// Held by its program for as long as that is there: two on one disk would destroy it.
pub fn lock(folder: &Path) -> io::Result<File> {
    let lock = File::create(folder.join("lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("this computer runs already"))?;
    Ok(lock)
}

/// Reads what is written down of the one in `folder`.
pub fn read(folder: &Path) -> io::Result<Kept> {
    let file = folder.join(SETTINGS);
    let failed = |error: String| io::Error::other(format!("{}: {error}", file.display()));
    let text = std::fs::read(&file).map_err(|error| failed(error.to_string()))?;
    serde_json::from_slice(&text).map_err(|error| failed(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hideos_is_offered_for_the_processor_of_every_mac() {
        let ours = |os, arch| feed_for(os, arch, None);
        for arch in ["x86_64", "aarch64"] {
            let address = format!("{HIDEOS}-{arch}.json");
            assert_eq!(ours("macos", arch), Some(address));
        }
        assert_eq!(ours("linux", "x86_64"), None);
        assert_eq!(ours("windows", "x86_64"), None);

        let named = |os, arch| feed_for(os, arch, Some("http://here/one.json".into()));
        assert!(named("macos", "aarch64").is_some() && named("linux", "x86_64").is_some());
        assert_eq!(named("linux", "aarch64"), None);
    }

    #[test]
    fn a_computer_on_the_wire() {
        let computer = Computer {
            name: "work".into(),
            kept: Kept {
                system: "hideos".into(),
                edition: "workstation".into(),
                choices: Choices {
                    cpus: 4,
                    memory: 4 << 30,
                    sharp: false,
                },
            },
            now: Some(Now {
                on: true,
                ..Now::default()
            }),
            error: None,
        };
        let text = serde_json::to_string(&computer).unwrap();
        assert_eq!(
            text,
            r#"{"name":"work","system":"hideos","edition":"workstation","choices":{"cpus":4,"memory":4294967296,"sharp":false},"now":{"on":true,"shown":false,"leaving":false,"stays_on":false},"error":null}"#
        );
        assert_eq!(serde_json::from_str::<Computer>(&text).unwrap(), computer);
    }

    #[test]
    fn what_it_is_called() {
        assert_eq!(title("hideos", "workstation"), "hideOS Workstation");
        assert_eq!(title("other", ""), "other");
    }

    #[test]
    fn the_longest_name_has_a_socket() {
        let paths = Paths::for_home(Path::new("/Users/somebody-with-a-name"));
        let socket = paths.computer_socket(&"a".repeat(40));
        assert!(socket.as_os_str().len() <= 103, "{}", socket.display());
    }
}
