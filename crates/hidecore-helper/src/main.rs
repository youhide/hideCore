//! `hidecore-helper`: launchd starts it as root for one connection, which is its
//! standard input, and it ends after the answer (ADR 0034).

#[cfg(target_os = "macos")]
fn main() {
    helper::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("hidecore-helper: only a Mac needs it");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod helper {
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    use hidecore_helper::{DONE, FOLDER, Order, PATIENCE, obey};
    use nix::sys::socket::{getsockopt, sockopt::LocalPeerCred};
    use nix::unistd::{Uid, User};

    /// The longest order, and its line's end.
    const LONGEST: u64 = 16;

    pub fn run() {
        let Ok(asked) = io::stdin().as_fd().try_clone_to_owned() else {
            return;
        };
        let mut asked = UnixStream::from(asked);
        let answer = match answer(&mut asked) {
            Ok(()) => DONE.to_owned(),
            Err(error) => error.to_string(),
        };
        // Who asked may be gone.
        let _ = writeln!(asked, "{answer}");
    }

    fn answer(asked: &mut UnixStream) -> io::Result<()> {
        let user = Uid::from_raw(getsockopt(asked, LocalPeerCred)?.uid());
        let home = home(
            user,
            Uid::from_raw(Path::new("/dev/console").metadata()?.uid()),
        )?;
        asked.set_read_timeout(Some(PATIENCE))?;
        asked.set_write_timeout(Some(PATIENCE))?;
        let order = Order::parse(&line(asked)?);
        let order = order.ok_or_else(|| io::Error::other("the helper knows no such order"))?;
        obey(order, Path::new(FOLDER), &home)
    }

    /// The link is one for the whole Mac: only who sits at it moves it.
    fn home(user: Uid, at_the_screen: Uid) -> io::Result<PathBuf> {
        if user.is_root() || user != at_the_screen {
            return Err(io::Error::other(
                "only the user at the screen can change where /var/run/docker.sock leads",
            ));
        }
        let user = User::from_uid(user)?;
        user.map(|user| user.dir)
            .ok_or_else(|| io::Error::other("the system does not know this user"))
    }

    fn line(from: &mut impl Read) -> io::Result<String> {
        let mut line = String::new();
        BufReader::new(from.take(LONGEST)).read_line(&mut line)?;
        let whole = line.strip_suffix('\n').map(str::to_owned);
        whole.ok_or_else(|| io::Error::other("the order has no end"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_who_sits_at_the_mac_is_served() {
            let me = Uid::current();
            let other = Uid::from_raw(me.as_raw() + 1);
            assert!(home(me, other).is_err());
            assert!(home(Uid::from_raw(0), Uid::from_raw(0)).is_err());
            if !me.is_root() {
                assert!(home(me, me).unwrap().is_absolute());
            }
        }

        #[test]
        fn a_line_is_short_and_ends() {
            assert_eq!(line(&mut &b"take\nmore"[..]).unwrap(), "take");
            assert!(line(&mut &b"take"[..]).is_err());
            assert!(line(&mut &[b'a'; 100][..]).is_err());
        }
    }
}
