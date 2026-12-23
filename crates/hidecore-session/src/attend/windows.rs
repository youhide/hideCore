//! Windows, whose console tells of its size among the keys.

use std::io::{self, Write};
use std::sync::Arc;

use hidecore_core::machine::{MAX_PIECE, Piece};
use hidecore_platform::ipc::BlockingStream;
use hidecore_platform::windows::console::{self, Keys, Said, Taken};

use super::Sender;

pub type Stream = BlockingStream;

/// Not what the terminals of Unix programs have here, which is a pipe to Windows.
pub fn is_at_one() -> bool {
    console::is_at_one()
}

pub fn size() -> Option<(u16, u16)> {
    console::size()
}

pub fn outputs() -> (impl Write, impl Write) {
    (Said::Output, Said::Errors)
}

/// Has the program get this process's input, and with a terminal its size too.
pub fn take(sender: &Arc<Sender>, terminal: bool) -> io::Result<Taken> {
    let taken = Taken::begin(terminal)?;
    let sender = sender.clone();
    if terminal {
        // It may have changed since the program was asked for.
        sender.send_size()?;
        std::thread::spawn(move || type_to(&sender));
    } else {
        std::thread::spawn(move || sender.carry(io::stdin()));
    }
    Ok(taken)
}

fn type_to(sender: &Sender) -> io::Result<()> {
    let mut keys = Keys::default();
    loop {
        let done = keys.wait()?;
        if done.resized {
            sender.send_size()?;
        }
        for typed in done.typed.chunks(MAX_PIECE) {
            sender.send(&Piece::Input(typed.to_vec()))?;
        }
    }
}
