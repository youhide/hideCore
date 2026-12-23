//! macOS and Linux.

use std::io::{self, IsTerminal, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use signal_hook::consts::SIGWINCH;
use signal_hook::iterator::Signals;

use super::Sender;

pub type Stream = UnixStream;

pub fn is_at_one() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn size() -> Option<(u16, u16)> {
    let size = tcgetwinsize(io::stdout()).ok()?;
    (size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row))
}

pub fn outputs() -> (impl Write, impl Write) {
    (io::stdout(), io::stderr())
}

/// Has the program get this process's input, and with a terminal its size too.
pub fn take(sender: &Arc<Sender>, terminal: bool) -> io::Result<Option<Raw>> {
    let mut signals = Signals::new([SIGWINCH])?;
    let raw = terminal.then(Raw::begin).transpose()?;
    if terminal {
        // It may have changed since the program was asked for.
        sender.send_size()?;
        let sender = sender.clone();
        std::thread::spawn(move || {
            for _ in signals.forever() {
                if sender.send_size().is_err() {
                    return;
                }
            }
        });
    }
    let sender = sender.clone();
    std::thread::spawn(move || sender.carry(io::stdin()));
    Ok(raw)
}

/// The terminal gives every key to the program's, until this is dropped.
pub struct Raw(Termios);

impl Raw {
    fn begin() -> io::Result<Self> {
        let before = tcgetattr(io::stdin())?;
        let mut raw = before.clone();
        raw.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
        Ok(Self(before))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Drain, &self.0);
    }
}
