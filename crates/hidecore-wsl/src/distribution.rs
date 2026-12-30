//! The distribution called `hidecore`, and the box in it.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use hidecore_core::boxed;
use hidecore_core::model::VmUsage;
use hidecore_core::room::Haste;
use hidecore_core::wsl::{Answer, Ask, DISTRIBUTION, HOLD, INSTALL, LAUNCHER, Place};
use hidecore_platform::console;
use serde::de::IgnoredAny;

use crate::compact;
use crate::program::{self, Wsl};

/// Importing and unpacking write some hundred megabytes, on a disk that may be slow.
const LONG: Duration = Duration::from_secs(300);
/// The VM, the distribution and the box, from nothing.
const START: Duration = Duration::from_secs(120);
/// For what a box that runs is asked.
const ANSWER: Duration = Duration::from_secs(10);
/// How long the launcher may take to end the box once its input ended.
const END: Duration = Duration::from_secs(10);
/// How often a distribution that WSL is at work on is asked for again.
const LOOK: Duration = Duration::from_millis(500);

/// How often who waits for an answer looks whether hideCore ends.
const ENDS: Duration = Duration::from_millis(200);

/// The disk that importing makes in the folder it is given.
pub(crate) const DISK: &str = "ext4.vhdx";
/// What WSL says of a distribution that it is compacting, in every language. It goes on with
/// that also where who asked for it has ended.
const COMPACTING: &str = "E_ILLEGAL_STATE_CHANGE";
/// How long a start waits for the end of that: a disk of 70 GB took a minute.
const COMPACTED: Duration = Duration::from_secs(10 * 60);
/// After how long who waits for the start is told.
const TELLS: Duration = Duration::from_secs(3);

/// Beside it while that lasts: a disk that it left halfway has nothing of the user's.
const IMPORTING: &str = "importing";

/// What hideCore ships for it.
#[derive(Clone, Debug)]
pub struct Package {
    /// The distribution as it is imported: the launcher and the settings that WSL reads.
    pub system: PathBuf,
    /// The guest's base system, packed.
    pub base: PathBuf,
    /// What carries the box's network.
    pub pasta: PathBuf,
}

impl Package {
    /// The files in the folder of the guest.
    pub fn in_folder(guest: &Path) -> io::Result<Self> {
        let package = Self {
            system: guest.join("distribution.tar.gz"),
            base: guest.join("base.tar.gz"),
            pasta: guest.join("pasta"),
        };
        for file in [&package.system, &package.base, &package.pasta] {
            if !file.is_file() {
                return Err(io::Error::other(format!(
                    "no {}: build the guest (guest/README.md)",
                    file.display()
                )));
            }
        }
        Ok(package)
    }

    /// What the unpacked base system is called: another file is another name.
    pub(crate) fn name(&self) -> io::Result<String> {
        let file = self.base.metadata()?;
        let changed = file.modified()?.duration_since(UNIX_EPOCH);
        let changed = changed.map_or(0, |since| since.as_nanos());
        Ok(format!("base-{}-{changed}", file.len()))
    }
}

pub struct Distribution {
    pub(crate) wsl: Wsl,
    /// Where its disk is.
    pub(crate) folder: PathBuf,
    pub(crate) package: Package,
}

impl Distribution {
    pub fn new(wsl: Wsl, folder: PathBuf, package: Package) -> Self {
        Self {
            wsl,
            folder,
            package,
        }
    }

    /// Runs the box, which `start` describes. What Linux says goes to `console`. The first
    /// time it imports the distribution, and after an update it unpacks the new base system.
    /// `waits` hears what it waits for, if that takes long.
    pub fn start(
        &self,
        start: &Ask,
        console: &Path,
        waits: &mut dyn FnMut(String),
        ends: &AtomicBool,
    ) -> io::Result<Held> {
        // What is asked of WSL beforehand takes a good part of a second, so it is asked
        // only the first time and when something went wrong.
        let is_new = !self.folder.join(DISK).exists() || self.folder.join(IMPORTING).exists();
        if is_new {
            self.import()?;
        }
        let name = self.package.name()?;
        let held = self
            .hold_in_time(&name, start, console, waits, ends)
            .and_then(|held| {
                let Some(held) = held else {
                    self.install(&name)?;
                    return self.hold(&name, start, console, ends);
                };
                Ok(Some(held))
            });
        match held {
            Ok(Some(held)) => Ok(held),
            Ok(None) => Err(io::Error::other(
                "the base system is not there once unpacked",
            )),
            Err(error) if is_new => Err(error),
            Err(error) => {
                self.wsl.check()?;
                if !self.is_there()? {
                    return Err(io::Error::other(format!(
                        "WSL does not know the distribution {DISTRIBUTION} any more, and its \
                         disk is still in {}: it has hideCore's images and volumes",
                        self.folder.display()
                    )));
                }
                Err(error)
            }
        }
    }

    fn is_there(&self) -> io::Result<bool> {
        let names = self.wsl.distributions()?;
        // As WSL compares them.
        Ok(names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(DISTRIBUTION)))
    }

    fn import(&self) -> io::Result<()> {
        self.wsl.check()?;
        let importing = self.folder.join(IMPORTING);
        if importing.exists() {
            if self.is_there()? {
                // Only the last step was missing.
                return fs::remove_file(importing);
            }
            match fs::remove_file(self.folder.join(DISK)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        } else if self.is_there()? {
            return Err(io::Error::other(format!(
                "WSL has a distribution called {DISTRIBUTION} that is not hideCore's: rename or \
                 remove it, and start hideCore again"
            )));
        }
        fs::create_dir_all(&self.folder)?;
        fs::write(&importing, "")?;
        let args = [
            OsStr::new("--import"),
            DISTRIBUTION.as_ref(),
            self.folder.as_ref(),
            self.package.system.as_ref(),
            "--version".as_ref(),
            "2".as_ref(),
        ];
        let ended = self.wsl.run(args, LONG, |_| Ok(()))?;
        if ended.worked() {
            return fs::remove_file(importing);
        }
        Err(io::Error::other(format!(
            "WSL did not import hideCore's distribution: {}",
            ended.said
        )))
    }

    /// Puts the base system `name` in it.
    fn install(&self, name: &str) -> io::Result<()> {
        let (mut pasta, mut base) = (
            File::open(&self.package.pasta)?,
            File::open(&self.package.base)?,
        );
        let ended = self.wsl.run(inside(&[INSTALL, name]), LONG, |input| {
            input.write_all(&pasta.metadata()?.len().to_be_bytes())?;
            io::copy(&mut pasta, input)?;
            io::copy(&mut base, input)?;
            input.flush()
        })?;
        if ended.worked() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "unpacking hideCore's system in WSL: {}",
            ended.said
        )))
    }

    /// [`Self::hold`], once WSL is done with compacting the disk, if it is at it.
    fn hold_in_time(
        &self,
        name: &str,
        start: &Ask,
        console: &Path,
        waits: &mut dyn FnMut(String),
        ends: &AtomicBool,
    ) -> io::Result<Option<Held>> {
        let begun = Instant::now();
        let mut told = false;
        loop {
            match self.hold(name, start, console, ends) {
                Err(error) if error.to_string().contains(COMPACTING) => {
                    if ends.load(Ordering::SeqCst) {
                        return Err(error);
                    }
                    // Without where to look for an answer, which WSL adds to all it says.
                    let error = error.to_string();
                    let error: Vec<_> = error
                        .lines()
                        .filter(|line| !line.contains("http"))
                        .collect();
                    let error = error.join(" ");
                    if begun.elapsed() >= COMPACTED {
                        return Err(io::Error::other(format!(
                            "WSL is still at work on hideCore's disk: start hideCore again later. \
                             It says: {error}"
                        )));
                    }
                    if !told && begun.elapsed() >= TELLS {
                        told = true;
                        // Its code may have other reasons, which only its own words tell.
                        waits(format!(
                            "WSL is at work on hideCore's disk, as when space goes back to Windows. \
                             hideCore waits for the end of that, for {} minutes at most. WSL says: \
                             {error}",
                            COMPACTED.as_secs() / 60
                        ));
                    }
                    std::thread::sleep(LOOK);
                }
                held => return held,
            }
        }
    }

    /// `None` if there is no base system of that name yet.
    fn hold(
        &self,
        name: &str,
        start: &Ask,
        file: &Path,
        ends: &AtomicBool,
    ) -> io::Result<Option<Held>> {
        let mut child = self
            .wsl
            .command(inside(&[HOLD, name]))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let said = child.stderr.take().expect("piped");
        let said = console::keep(said, file)?;
        let input = child.stdin.take().expect("piped");
        let (tell, answers) = channel();
        let words = Arc::new(Mutex::new(String::new()));
        let output = BufReader::new(child.stdout.take().expect("piped"));
        std::thread::spawn({
            let words = words.clone();
            move || {
                for line in output.lines().map_while(Result::ok) {
                    // What is no answer is of `wsl.exe`, which complains here.
                    match serde_json::from_str::<Answer>(&line) {
                        Ok(answer) => {
                            if tell.send(answer).is_err() {
                                return;
                            }
                        }
                        Err(_) => {
                            let mut words = words.lock().expect("never poisoned");
                            words.push_str(line.trim());
                            words.push('\n');
                        }
                    }
                }
            }
        });
        let mut line = Line {
            input: Some(input),
            answers,
        };
        let answer = line.ask_until(start, START, ends);
        let mut held = Held {
            child: Mutex::new(child),
            line: Mutex::new(line),
            place: Place::Vsock {
                vm: String::new(),
                ports: Vec::new(),
            },
            kvm: false,
            haste: Mutex::new(Haste::new(0)),
        };
        match answer {
            Ok(Answer::Ready { place, kvm, keeps }) => {
                (held.place, held.kvm) = (place, kvm);
                held.haste = Mutex::new(Haste::new(keeps));
                Ok(Some(held))
            }
            other => {
                held.kill()?;
                said.end();
                let words = words.lock().expect("never poisoned").trim().to_owned();
                match other {
                    Ok(Answer::Missing) => Ok(None),
                    // The first complaint in there is the nearest to the cause.
                    Ok(Answer::Failed { why }) => Err(io::Error::other(
                        boxed::first_complaint(file).unwrap_or(why),
                    )),
                    Ok(other) => Err(io::Error::other(format!("unexpected {other:?}"))),
                    Err(_) if !words.is_empty() => Err(io::Error::other(explained(&words))),
                    Err(error) => Err(error),
                }
            }
        }
    }
}

/// WSL's words, and what they come from where that is known.
fn explained(words: &str) -> String {
    // It cannot attach the disk of a distribution that Windows took from it.
    let lost_disk = ["Error code: 6", "failure step: 2"];
    let help = if lost_disk.iter().all(|one| words.contains(one)) {
        LOST_DISK
    } else {
        ""
    };
    format!("{help}WSL: {words}")
}

const LOST_DISK: &str = "WSL cannot open hideCore's disk. Windows takes it away when the drive that \
     it is on gets full. Free some space there, then restart the computer. Or run wsl --shutdown \
     in a terminal, which ends all that runs in WSL, other distributions too. ";

/// Deleting the distribution with all that is in it. It is asked about first, which changes
/// nothing: one that hideCore did not make is refused then.
pub struct Deletion {
    wsl: Wsl,
    folder: PathBuf,
}

impl Deletion {
    /// Of the distribution whose disk is in `folder`.
    pub fn of(wsl: Wsl, folder: PathBuf) -> io::Result<Self> {
        let deletion = Self { wsl, folder };
        deletion.is_registered()?;
        Ok(deletion)
    }

    /// Whether WSL knows it. By its name alone it could be anybody's: hideCore's has its disk
    /// in hideCore's folder.
    fn is_registered(&self) -> io::Result<bool> {
        let Some(its) = self.wsl.folder_of(DISTRIBUTION)? else {
            return Ok(false);
        };
        if is_same(&its, &self.folder) {
            return Ok(true);
        }
        Err(io::Error::other(format!(
            "WSL has a distribution called {DISTRIBUTION} in {}, which is not hideCore's: nothing \
             was deleted",
            its.display()
        )))
    }

    /// What may stay of the user's data after it, and where: to be said before the note goes.
    pub fn may_stay(&self) -> Option<String> {
        compact::may_stay(&self.folder)
    }

    pub fn run(&self) -> io::Result<()> {
        if self.is_registered()? {
            let args = ["--unregister", DISTRIBUTION];
            let ended = self.wsl.run(args, LONG, |_| Ok(()))?;
            if !ended.worked() {
                return Err(io::Error::other(format!(
                    "WSL did not delete hideCore's distribution: {}",
                    ended.said
                )));
            }
        }
        // One that was made before its space was given back may be on another drive.
        if let Ok(Some(copied)) = compact::noted::<IgnoredAny>(&self.folder) {
            compact::forget(&self.folder, &copied)?;
        }
        // Also a disk that WSL had forgotten.
        match fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Whether both name one folder, which WSL writes as `\\?\C:\…` or as it was given.
fn is_same(one: &Path, other: &Path) -> bool {
    match (one.canonicalize(), other.canonicalize()) {
        (Ok(one), Ok(other)) => one == other,
        // One that is not there, or not ours to see, is taken by its name.
        _ => {
            let name = |path: &Path| {
                let path = path.to_string_lossy().to_lowercase().replace('/', "\\");
                let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
                path.trim_end_matches('\\').to_owned()
            };
            name(one) == name(other)
        }
    }
}

/// The launcher in the distribution, as root there. Without a shell in between, which would
/// make something of what is in the arguments.
fn inside<'a>(args: &[&'a str]) -> Vec<&'a str> {
    as_root(LAUNCHER, args)
}

/// The same for the launcher at a path in there.
pub(crate) fn as_root<'a>(launcher: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut all = vec!["--distribution", DISTRIBUTION, "--user", "root"];
    // Its own folder, for it sees none of the computer's.
    all.extend(["--cd", "/", "--exec", launcher]);
    all.extend(args);
    all
}

/// The two ways to the launcher.
struct Line {
    /// `None` once it was told to end.
    input: Option<ChildStdin>,
    answers: Receiver<Answer>,
}

impl Line {
    fn ask(&mut self, ask: &Ask, limit: Duration) -> io::Result<Answer> {
        self.ask_until(ask, limit, &AtomicBool::new(false))
    }

    /// Waits no longer once `ends` is set.
    fn ask_until(&mut self, ask: &Ask, limit: Duration, ends: &AtomicBool) -> io::Result<Answer> {
        let ended = || io::Error::new(io::ErrorKind::BrokenPipe, "the box in WSL ended");
        let mut line = serde_json::to_vec(ask).map_err(io::Error::other)?;
        line.push(b'\n');
        let input = self.input.as_mut().ok_or_else(ended)?;
        // One that has ended may have said why before it was asked: its answer counts, and
        // without one there is no more to come.
        let _ = input.write_all(&line).and_then(|()| input.flush());
        let asked = Instant::now();
        let why = loop {
            let left = limit.saturating_sub(asked.elapsed());
            match self.answers.recv_timeout(left.min(ENDS)) {
                Ok(answer) => return Ok(answer),
                Err(RecvTimeoutError::Disconnected) => return Err(ended()),
                Err(RecvTimeoutError::Timeout) if ends.load(Ordering::SeqCst) => {
                    break "hideCore is stopping";
                }
                Err(RecvTimeoutError::Timeout) if left <= ENDS => {
                    break "the box in WSL does not answer";
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        };
        // Its answer to this must not be taken for one to the next.
        self.input = None;
        Err(io::Error::new(io::ErrorKind::TimedOut, why))
    }
}

/// The box while it runs. It ends with this, or by itself: when its agent powers it off, or
/// when the user ends WSL.
pub struct Held {
    child: Mutex<Child>,
    line: Mutex<Line>,
    place: Place,
    kvm: bool,
    haste: Mutex<Haste>,
}

impl Held {
    /// Whether it has a `/dev/kvm`.
    pub fn kvm(&self) -> bool {
        self.kvm
    }

    /// Where its agent answers.
    pub fn place(&self) -> &Place {
        &self.place
    }

    pub fn running(&self) -> bool {
        let mut child = self.child.lock().expect("never poisoned");
        matches!(child.try_wait(), Ok(None))
    }

    fn ask(&self, ask: &Ask) -> io::Result<Answer> {
        match self.line.lock().expect("never poisoned").ask(ask, ANSWER)? {
            Answer::Failed { why } => Err(io::Error::other(why)),
            answer => Ok(answer),
        }
    }

    pub fn pause(&self) -> io::Result<()> {
        self.ask(&Ask::Pause).map(drop)
    }

    pub fn resume(&self) -> io::Result<()> {
        self.ask(&Ask::Resume).map(drop)
    }

    /// Has Linux write sooner or later what it is given, by how much is `free` on the drive. Returns
    /// how much of that is not to be used up before this is asked again.
    pub fn mind_room(&self, free: u64) -> io::Result<u64> {
        let mut haste = self.haste.lock().expect("never poisoned");
        if let Some(on) = haste.next(free) {
            self.ask(&Ask::Haste { on })?;
        }
        Ok(haste.reserve())
    }

    pub fn usage(&self) -> Option<VmUsage> {
        match self.ask(&Ask::Usage) {
            Ok(Answer::Usage { usage }) => usage,
            _ => None,
        }
    }

    /// Ends the box at once.
    pub fn kill(&self) -> io::Result<()> {
        self.line.lock().expect("never poisoned").input = None;
        let mut child = self.child.lock().expect("never poisoned");
        match program::end(&mut child, END) {
            // Then without the launcher's help. It ended `wsl.exe` itself.
            Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(()),
            ended => ended.map(drop),
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn a_disk_that_windows_took_is_explained() {
        let words = "The distribution failed to start. Error code: 6, failure step: 2\nError code: \
                     Wsl/Service/CreateInstance/E_FAIL";
        let told = explained(words);
        assert!(
            told.starts_with(LOST_DISK) && told.ends_with(words),
            "{told}"
        );
        assert_eq!(explained("Something else"), "WSL: Something else");
    }

    /// As a launcher without the base system, which says so and does not wait to be asked.
    #[test]
    fn the_last_word_of_one_that_ended_counts() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        child.wait().unwrap();
        let (tell, answers) = channel();
        tell.send(Answer::Missing).unwrap();
        drop(tell);
        let mut line = Line { input, answers };
        let answer = line.ask(&Ask::Usage, START);
        assert!(matches!(answer, Ok(Answer::Missing)), "{answer:?}");
        let ended = line.ask(&Ask::Usage, START).unwrap_err();
        assert_eq!(ended.to_string(), "the box in WSL ended");
    }
}
