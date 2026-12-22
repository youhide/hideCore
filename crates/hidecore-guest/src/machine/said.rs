//! What a package manager says of how far it is, out of all it says, for the user
//! who waits for a machine.

use hidecore_core::machine::Progress;

/// What a line of a setup script's begins with when it is for the user.
const OURS: &str = "hidecore: ";

/// The longest text that is told.
const LONGEST: usize = 100;

/// `None` for a line that says nothing of it, as most do.
pub fn progress(line: &str) -> Option<Progress> {
    if let Some(text) = line.strip_prefix(OURS) {
        return doing(text, 0, 0);
    }
    apt(line).or_else(|| counted(line))
}

fn doing(text: &str, done: u64, total: u64) -> Option<Progress> {
    let text: String = text.trim().chars().take(LONGEST).collect();
    let plain = !text.is_empty() && !text.contains(char::is_control);
    plain.then_some(Progress::Doing { text, done, total })
}

/// apt's own report, `dlstatus:12:40.5:Retrieving file 12 of 60` while it gets the
/// packages, then `pmstatus:curl:12.5:Unpacking curl (amd64)`: in all, one after
/// the other.
fn apt(line: &str) -> Option<Progress> {
    // What dpkg says may stand before it on the line.
    let (before, rest) = [("dlstatus:", 0.), ("pmstatus:", 50.)]
        .into_iter()
        .find_map(|(kind, before)| Some((before, line.split_once(kind)?.1)))?;
    // What it is at, which may have a colon in it too, as `libc6:amd64`.
    let mut parts = rest.split(':').skip(1);
    let percent = parts.by_ref().find_map(|part| part.parse::<f64>().ok())?;
    let percent = percent.clamp(0., 100.);
    let text = parts.collect::<Vec<_>>().join(":");
    doing(&text, ((before + percent / 2.) * 10.) as u64, 1000)
}

/// `(3/49) Installing bash (5.3-r1)`, as apk and pacman count, and
/// `[ 3/120] Installing bash-0:5.3   100% | 1.1 MiB/s`, as dnf does.
fn counted(line: &str) -> Option<Progress> {
    let line = line.trim();
    let end = match line.chars().next()? {
        '(' => ')',
        '[' => ']',
        _ => return None,
    };
    let (count, text) = line[1..].split_once(end)?;
    let (done, total) = count.split_once('/')?;
    let (done, total) = (done.trim().parse().ok()?, total.trim().parse().ok()?);
    // dnf writes the package's own percentage after its name, in columns.
    let text = text.trim().split("  ").next()?;
    let words = text.split(' ').take_while(|word| !word.ends_with('%'));
    let text = words.collect::<Vec<_>>().join(" ");
    let text = text.trim_end_matches('.');
    (done <= total && total > 0).then(|| doing(text, done, total))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_package_manager_is_understood() {
        let told = |line| match progress(line)? {
            Progress::Doing { text, done, total } => Some((text, done, total)),
            other => panic!("{other:?}"),
        };
        let some = |text: &str, done, total| Some((text.to_owned(), done, total));
        assert_eq!(
            told("hidecore: Making its keys"),
            some("Making its keys", 0, 0)
        );
        assert_eq!(
            told("dlstatus:12:40.5:Retrieving file 12 of 60"),
            some("Retrieving file 12 of 60", 202, 1000)
        );
        assert_eq!(
            told("pmstatus:libc6:amd64:50.0000:Unpacking libc6:amd64"),
            some("Unpacking libc6:amd64", 750, 1000)
        );
        assert_eq!(
            told("Setting up x ...pmstatus:dpkg-exec:100:Running dpkg"),
            some("Running dpkg", 1000, 1000)
        );
        assert_eq!(
            told("(3/49) Installing bash (5.3-r1)"),
            some("Installing bash (5.3-r1)", 3, 49)
        );
        assert_eq!(
            told("( 7/120) installing systemd..."),
            some("installing systemd", 7, 120)
        );
        assert_eq!(
            told("[ 3/120] Installing bash-0:5.3.0-2 100% |   1.1 MiB/s |   3.4 MiB |  00m03s"),
            some("Installing bash-0:5.3.0-2", 3, 120)
        );
        for line in [
            "",
            "(",
            "(Reading database ... 5%",
            "[1/0] x",
            "[9/2] x",
            "(1/2)",
            "Get:1 http://archive.ubuntu.com/ubuntu resolute InRelease",
        ] {
            assert_eq!(told(line), None, "{line}");
        }
    }
}
