//! What hideCore and a system's installer say to each other, a line of JSON at a time, on a
//! port of the computer's own. The installer asks where to go, tells how far it is and turns
//! the computer off.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The port's name inside, in `/dev/virtio-ports`.
pub const PORT: &str = "os.hide.Install1";

/// How long the installer may take to say something. It begins with a whole boot.
const PATIENCE: Duration = Duration::from_secs(5 * 60);
/// Bytes of the longest line that is read.
const LINE: u64 = 64 * 1024;

/// What is told while it installs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum News {
    /// So much is done, from 0 to 1.
    Part(f32),
    /// It waits for an answer on its screen.
    Asks,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Says {
    Asking {
        disks: Vec<Found>,
    },
    /// Nothing answered it: it asks on its screen now.
    Screen,
    Installing {
        progress: f32,
    },
    Done,
    Failed {
        why: String,
    },
}

/// A disk that it could install to.
#[derive(Debug, Deserialize)]
struct Found {
    path: String,
    bytes: u64,
    empty: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Answer {
    install: Install,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Install {
    disk: String,
    encrypt: bool,
}

/// Has the installer at the other end install its system, and hears from it until it is done.
pub fn install(stream: UnixStream, mut tell: impl FnMut(News)) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    let mut answers = stream.try_clone()?;
    let mut lines = BufReader::new(stream);
    loop {
        let mut line = Vec::new();
        let read = (&mut lines).take(LINE).read_until(b'\n', &mut line);
        match read {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err(io::Error::other("its installer says nothing any more"));
            }
            Err(error) => return Err(error),
        }
        if line.last() != Some(&b'\n') {
            return Err(io::Error::other("its installer ended in the middle"));
        }
        let says = serde_json::from_slice(&line)
            .map_err(|error| io::Error::other(format!("its installer is another one: {error}")))?;
        match says {
            Says::Asking { disks } => {
                let disk = largest_empty(disks)?;
                // It is a file of this computer's, encrypted with the rest where that is. Its own
                // encryption would ask for the password at every start, for want of a TPM.
                let encrypt = false;
                let install = Install { disk, encrypt };
                let mut answer = serde_json::to_vec(&Answer { install })?;
                answer.push(b'\n');
                answers.write_all(&answer)?;
            }
            Says::Screen => tell(News::Asks),
            Says::Installing { progress } => tell(News::Part(progress)),
            Says::Done => return Ok(()),
            Says::Failed { why } => return Err(io::Error::other(why)),
        }
    }
}

fn largest_empty(disks: Vec<Found>) -> io::Result<String> {
    let empty = disks.into_iter().filter(|disk| disk.empty);
    let disk = empty.max_by_key(|disk| disk.bytes);
    disk.map(|disk| disk.path)
        .ok_or_else(|| io::Error::other("its installer finds no empty disk"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an installer that says `lines` gets for an answer, and how it ends.
    fn with(lines: &[&str]) -> (io::Result<()>, String, Vec<News>) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        for line in lines {
            writeln!(theirs, "{line}").unwrap();
        }
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
        let mut told = Vec::new();
        let ended = install(ours, |part| told.push(part));
        let mut answer = String::new();
        theirs.read_to_string(&mut answer).unwrap();
        (ended, answer, told)
    }

    #[test]
    fn it_goes_to_the_empty_disk() {
        let (ended, answer, told) = with(&[
            r#"{"state":"asking","version":1,"edition":"workstation","disks":[{"path":"/dev/vdb","bytes":9000,"empty":false},{"path":"/dev/vda","bytes":8000,"empty":true}]}"#,
            r#"{"state":"installing","progress":0.42}"#,
            r#"{"state":"screen"}"#,
            r#"{"state":"done"}"#,
        ]);
        ended.unwrap();
        assert_eq!(
            answer,
            "{\"install\":{\"disk\":\"/dev/vda\",\"encrypt\":false}}\n"
        );
        assert_eq!(told, [News::Part(0.42), News::Asks]);
    }

    #[test]
    fn why_it_could_not_is_told() {
        let why = |lines: &[&str]| with(lines).0.unwrap_err().to_string();
        assert_eq!(why(&[r#"{"state":"failed","why":"no room"}"#]), "no room");
        assert!(why(&[r#"{"state":"asking","disks":[]}"#]).contains("no empty disk"));
        assert!(why(&[r#"{"state":"installing","progress":0.1}"#]).contains("in the middle"));
        assert!(why(&["login:"]).contains("another one"));
    }
}
