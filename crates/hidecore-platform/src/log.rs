//! What hideCore's programs write down, a line at a time, in a file that `hidecore logs` shows.
//! Several of them write to the same one: whoever the daemon starts beside itself does too.

use std::backtrace::{Backtrace, BacktraceStatus};
use std::fmt::Arguments;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use jiff::ZonedDateTime;

/// The most that a file has. The one before is there, too, under another name.
const MOST: u64 = 1 << 20;

static NAME: OnceLock<&str> = OnceLock::new();
static FILE: OnceLock<PathBuf> = OnceLock::new();

/// Names this program in its lines, and has a panic be such a line.
pub fn begin(name: &'static str) {
    let _ = NAME.set(name);
    std::panic::set_hook(Box::new(|panic| {
        line(format_args!("{panic}"));
        let trace = Backtrace::capture();
        if trace.status() == BacktraceStatus::Captured {
            line(format_args!("{trace}"));
        }
    }));
}

/// Writes one down, with the time.
pub fn line(text: Arguments) {
    let name = NAME.get().copied().unwrap_or("hidecore");
    // Whatever is wrong with the file, there is nowhere to say it.
    let _ = FILE.get().map(|file| keep_small(file));
    // One write, so that those of two programs never mix.
    let line = format!("{} {name}: {text}\n", stamp(&ZonedDateTime::now()));
    let _ = io::stderr().write_all(line.as_bytes());
}

/// The user's own time, and how far that is from everybody's: whoever is sent the log can read
/// it, and the hour that comes twice in autumn is not the same twice.
fn stamp(now: &ZonedDateTime) -> String {
    now.strftime("%Y-%m-%d %H:%M:%S%.3f%:z").to_string()
}

/// A line without its time and the name of who wrote it.
pub fn without_head<'a>(line: &'a str, name: &str) -> &'a str {
    let is_time = |head: &str| {
        head.bytes()
            .all(|b| b.is_ascii_digit() || b" -+:.".contains(&b))
    };
    line.split_once(name)
        .filter(|(head, _)| is_time(head))
        .and_then(|(_, rest)| rest.strip_prefix(": "))
        .unwrap_or(line)
}

/// Has this program write to `file` from now on, unless somebody looks on in a terminal.
pub fn to_file(file: &Path) -> io::Result<()> {
    if io::stderr().is_terminal() {
        return Ok(());
    }
    fs::create_dir_all(file.parent().expect("the logs' folder"))?;
    let to = OpenOptions::new().create(true).append(true).open(file)?;
    #[cfg(unix)]
    rustix::stdio::dup2_stderr(&to)?;
    #[cfg(windows)]
    crate::windows::write_errors_to(to)?;
    let _ = FILE.set(file.to_owned());
    Ok(())
}

/// Where the lines are that were in `file` before those that are.
pub fn before(file: &Path) -> PathBuf {
    file.with_extension("old.log")
}

/// Moves what is in `file` out of it once that is a lot. The file stays the same one, because
/// others have it open. They have to append to it.
pub fn keep_small(file: &Path) -> io::Result<()> {
    shorten(file, MOST)
}

/// What was written since `reader` last read from `file`, which it has open.
pub fn read_on(file: &Path, reader: &mut File) -> io::Result<Vec<u8>> {
    let mut new = Vec::new();
    let at = reader.stream_position()?;
    if reader.metadata()?.len() < at {
        // What was in it moved, with some that was not read yet. If it began anew, nothing did.
        if let Ok(mut old) = File::open(before(file))
            && old.metadata()?.len() >= at
        {
            old.seek(SeekFrom::Start(at))?;
            old.read_to_end(&mut new)?;
        }
        reader.rewind()?;
    }
    reader.read_to_end(&mut new)?;
    Ok(new)
}

fn shorten(file: &Path, most: u64) -> io::Result<()> {
    if fs::metadata(file)?.len() <= most {
        return Ok(());
    }
    let mut old = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(before(file))?;
    // Another program may be at it.
    old.lock()?;
    let mut from = File::open(file)?;
    let length = from.metadata()?.len();
    if length <= most {
        return Ok(());
    }
    old.set_len(0)?;
    // It may have grown for years, before there was a limit.
    let skipped = length.saturating_sub(2 * most);
    from.seek(SeekFrom::Start(skipped))?;
    let mut from = BufReader::new(from);
    if skipped > 0 {
        from.skip_until(b'\n')?;
    }
    io::copy(&mut from.take(2 * most), &mut old)?;
    OpenOptions::new().write(true).open(file)?.set_len(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_says_which_of_two_same_hours_it_was() {
        let at = |text: &str| stamp(&text.parse().unwrap());
        assert_eq!(
            at("2026-12-30T14:03:07.0421-03:00[America/Sao_Paulo]"),
            "2026-12-30 14:03:07.042-03:00"
        );
        assert_eq!(
            [
                at("2026-11-01T01:30-04:00[America/New_York]"),
                at("2026-11-01T01:30-05:00[America/New_York]"),
            ],
            [
                "2026-11-01 01:30:00.000-04:00",
                "2026-11-01 01:30:00.000-05:00"
            ]
        );
    }

    #[test]
    fn a_line_is_read_without_its_head() {
        for (line, text) in [
            (
                "2026-12-30 14:03:07.042-03:00 hidecored: no guest",
                "no guest",
            ),
            // Of an older hideCore.
            ("hidecored: no guest", "no guest"),
            ("no hidecored: here", "no hidecored: here"),
            ("hidecored", "hidecored"),
        ] {
            assert_eq!(without_head(line, "hidecored"), text);
        }
    }

    #[test]
    fn who_has_the_file_open_goes_on_writing_to_it() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.log");
        let open = || OpenOptions::new().create(true).append(true).open(&file);
        let (mut one, mut other) = (open().unwrap(), open().unwrap());
        let mut all = String::new();
        for at in 0..100 {
            let line = format!("line {at}\n");
            shorten(&file, 200).unwrap();
            let to = if at % 2 == 0 { &mut one } else { &mut other };
            to.write_all(line.as_bytes()).unwrap();
            all += &line;
        }
        let read = |file: &Path| fs::read_to_string(file).unwrap();
        let (old, new) = (read(&before(&file)), read(&file));
        assert!(old.len() < 220 && new.len() < 220, "{old}{new}");
        assert!(all.ends_with(&(old + &new)));
        assert_eq!(folder.path().read_dir().unwrap().count(), 2);
    }

    #[test]
    fn whoever_follows_it_misses_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.log");
        let mut to = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .unwrap();
        let mut reader = File::open(&file).unwrap();
        let (mut all, mut read) = (Vec::<u8>::new(), Vec::<u8>::new());
        for at in 0..200 {
            let line = format!("line {at}\n");
            to.write_all(line.as_bytes()).unwrap();
            all.extend(line.as_bytes());
            shorten(&file, 300).unwrap();
            if at % 7 == 0 {
                read.extend(read_on(&file, &mut reader).unwrap());
            }
        }
        read.extend(read_on(&file, &mut reader).unwrap());
        assert_eq!(read, all);

        // One that began anew has nothing of before.
        fs::remove_file(before(&file)).unwrap();
        File::create(&file).unwrap();
        to.write_all(b"new\n").unwrap();
        assert_eq!(read_on(&file, &mut reader).unwrap(), b"new\n");
    }

    #[test]
    fn of_one_that_had_no_limit_the_last_lines_stay() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.log");
        let all: String = (0..1000).map(|at| format!("line {at}\n")).collect();
        fs::write(&file, &all).unwrap();
        shorten(&file, 200).unwrap();
        let old = fs::read_to_string(before(&file)).unwrap();
        assert!(old.starts_with("line ") && old.len() > 380 && all.ends_with(&old));
        assert_eq!(fs::read(&file).unwrap(), b"");
    }
}
