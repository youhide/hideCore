//! What hideCore needs root for on a Mac, and how it is asked for (ADR 0034): the link
//! at `/var/run/docker.sock`, where tools look that know no Docker contexts.
//!
//! The helper takes one word and no arguments. Whom it serves, and so where the link
//! leads, it learns from the system.
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// launchd listens here, and starts the helper for each connection.
pub const SOCKET: &str = "/var/run/io.github.youhide.hidecore.helper.sock";

/// The folder of the link. macOS empties it when it starts.
pub const FOLDER: &str = "/var/run";

/// The link, in its folder.
const LINK: &str = "docker.sock";
/// What was there before hideCore's.
const BEFORE: &str = "docker.sock.before-hidecore";
/// The new link until it takes its place.
const NEXT: &str = "docker.sock.hidecore";

/// Docker's socket in a user's home, as `hidecore_core::paths` has it.
const OURS: &str = ".hidecore/run/docker.sock";

/// The answer when it is done. Any other says why not.
pub const DONE: &str = "done";

/// How long either side waits for the other.
pub const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// The link leads to the hideCore of the user who asks.
    Take,
    /// What was there before is there again, if the link is still this user's.
    GiveBack,
}

impl Order {
    pub fn word(self) -> &'static str {
        match self {
            Self::Take => "take",
            Self::GiveBack => "give-back",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        [Self::Take, Self::GiveBack]
            .into_iter()
            .find(|order| order.word() == word)
    }
}

/// The note that the user wants the link, in hideCore's folder. It outlives the helper's
/// registration, which goes with each version that Homebrew removes.
pub fn note(data_dir: &Path) -> PathBuf {
    data_dir.join("docker-socket")
}

/// Has the helper do it.
pub fn ask(order: Order) -> io::Result<()> {
    let mut helper = UnixStream::connect(SOCKET)?;
    helper.set_read_timeout(Some(PATIENCE))?;
    helper.set_write_timeout(Some(PATIENCE))?;
    helper.write_all(format!("{}\n", order.word()).as_bytes())?;
    let mut answer = String::new();
    helper.take(1024).read_to_string(&mut answer)?;
    match answer.trim() {
        DONE => Ok(()),
        "" => Err(io::Error::other(
            "hideCore's helper ended without an answer",
        )),
        why => Err(io::Error::other(why.to_owned())),
    }
}

/// Whether tools that look at `/var/run/docker.sock` find `socket`.
pub fn leads_to(socket: &Path) -> bool {
    fs::read_link(Path::new(FOLDER).join(LINK)).is_ok_and(|to| to == socket)
}

/// Does `order` in `folder`, for the user whose home folder is `home`.
pub fn obey(order: Order, folder: &Path, home: &Path) -> io::Result<()> {
    if !home.is_absolute() {
        return Err(io::Error::other("the user has no home folder"));
    }
    // Two at once would each keep the other's link as what was there before.
    let one = File::open(folder)?;
    one.lock()?;
    let ours = home.join(OURS);
    let (link, before) = (folder.join(LINK), folder.join(BEFORE));
    let now = there(&link)?;
    match order {
        Order::Take if now.as_ref() == Some(&ours) => Ok(()),
        Order::Take => {
            let next = folder.join(NEXT);
            gone(&next)?;
            symlink(&ours, &next)?;
            match now {
                Some(_) => fs::rename(&link, &before)?,
                None => gone(&before)?,
            }
            fs::rename(&next, &link)
        }
        // Somebody took it since: what was before them is not to come back.
        Order::GiveBack if now != Some(ours) => gone(&before),
        Order::GiveBack => match there(&before)? {
            Some(_) => fs::rename(&before, &link),
            None => gone(&link),
        },
    }
}

/// Where the link at `path` leads. `None` without one.
fn there(path: &Path) -> io::Result<Option<PathBuf>> {
    match fs::read_link(path) {
        Ok(to) => Ok(Some(to)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        // An engine that runs as root may listen there itself.
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            Err(io::Error::other(format!(
                "{} is another program's own, and not a link",
                path.display()
            )))
        }
        Err(error) => Err(error),
    }
}

fn gone(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: &str = "/Users/ana";
    const HERS: &str = "/Users/ana/.hidecore/run/docker.sock";
    const OTHER: &str = "/Users/ana/.other/docker.sock";

    fn link(folder: &Path) -> Option<PathBuf> {
        fs::read_link(folder.join(LINK)).ok()
    }

    fn names(folder: &Path) -> usize {
        fs::read_dir(folder).unwrap().count()
    }

    #[test]
    fn the_socket_is_hidecore_s() {
        let paths = hidecore_core::paths::Paths::for_home(Path::new(ANA));
        assert_eq!(paths.docker_socket, Path::new(HERS));
        assert_eq!(Path::new(ANA).join(OURS), Path::new(HERS));
    }

    #[test]
    fn words_come_back_as_orders_and_nothing_else_does() {
        for order in [Order::Take, Order::GiveBack] {
            assert_eq!(Order::parse(order.word()), Some(order));
        }
        for word in ["", "take /etc", "TAKE"] {
            assert_eq!(Order::parse(word), None);
        }
    }

    #[test]
    fn what_was_there_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, ana) = (dir.path(), Path::new(ANA));
        symlink(OTHER, folder.join(LINK)).unwrap();
        for _ in 0..2 {
            obey(Order::Take, folder, ana).unwrap();
            assert_eq!(link(folder).as_deref(), Some(Path::new(HERS)));
        }
        for _ in 0..2 {
            obey(Order::GiveBack, folder, ana).unwrap();
            assert_eq!(link(folder).as_deref(), Some(Path::new(OTHER)));
            assert_eq!(names(folder), 1);
        }
    }

    #[test]
    fn nothing_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, ana) = (dir.path(), Path::new(ANA));
        obey(Order::GiveBack, folder, ana).unwrap();
        obey(Order::Take, folder, ana).unwrap();
        assert_eq!(link(folder).as_deref(), Some(Path::new(HERS)));
        obey(Order::GiveBack, folder, ana).unwrap();
        assert_eq!(names(folder), 0);
    }

    #[test]
    fn who_took_it_since_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, ana) = (dir.path(), Path::new(ANA));
        symlink("/older.sock", folder.join(LINK)).unwrap();
        obey(Order::Take, folder, ana).unwrap();
        fs::remove_file(folder.join(LINK)).unwrap();
        symlink(OTHER, folder.join(LINK)).unwrap();
        // Another user's hideCore is somebody else, too.
        obey(Order::GiveBack, folder, Path::new("/Users/bia")).unwrap();
        assert_eq!(link(folder).as_deref(), Some(Path::new(OTHER)));
        assert_eq!(names(folder), 1);
    }

    #[test]
    fn a_socket_of_another_s_own_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let _theirs = std::os::unix::net::UnixListener::bind(folder.join(LINK)).unwrap();
        for order in [Order::Take, Order::GiveBack] {
            assert!(obey(order, folder, Path::new(ANA)).is_err());
        }
        assert!(UnixStream::connect(folder.join(LINK)).is_ok());
        assert_eq!(names(folder), 1);
        assert!(obey(Order::Take, folder, Path::new("")).is_err());
    }
}
