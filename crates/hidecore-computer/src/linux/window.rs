//! The computer's window, from the side of who has the computer: the program of [`super::screen`]
//! is started for it, and ends with it.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Stdio;

use rustix::process::{Pid, Signal};
use serde_json::json;

use super::qmp::Qmp;
use super::screen::{Shows, WINDOW, Word};
use super::with_us;

/// One that is there. It ends when this is dropped.
pub struct Window {
    process: Pid,
    words: UnixStream,
}

impl Window {
    /// Opens it. `hear` is told what it says, and last of `None`: it was closed.
    pub fn open(
        shows: &Shows,
        qmp: &Qmp,
        hear: impl Fn(Option<Word>) + Send + 'static,
    ) -> io::Result<Self> {
        let (qemu, its_qemu) = UnixStream::pair()?;
        qmp.give(&qemu, "display")?;
        qmp.ask(
            "add_client",
            json!({ "protocol": "@dbus-display", "fdname": "display" }),
        )?;
        let (words, its_words) = UnixStream::pair()?;
        let mut child = with_us(Path::new("/proc/self/exe"))
            .arg(WINDOW)
            .arg(serde_json::to_string(shows)?)
            .stdin(Stdio::from(OwnedFd::from(its_qemu)))
            .stdout(Stdio::from(OwnedFd::from(its_words)))
            .spawn()?;
        let process = Pid::from_child(&child);
        let come = words.try_clone()?;
        std::thread::spawn(move || {
            Word::read(come).for_each(|word| hear(Some(word)));
            let _ = child.wait();
            hear(None);
        });
        Ok(Self { process, words })
    }

    pub fn say(&self, word: &Word) {
        // One that is just being closed is heard of.
        let _ = word.write(&self.words);
    }

    pub fn close(&self) {
        // It keeps its size, and closes.
        let _ = self.words.shutdown(std::net::Shutdown::Both);
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = rustix::process::kill_process(self.process, Signal::KILL);
    }
}
