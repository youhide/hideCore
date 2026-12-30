//! The clipboard, for text: from a program to the computer as soon as it is copied, and from the
//! computer to the program with the focus when it asks. What is in it is never written to a log.
//!
//! No program is waited for. What one copies is read from a pipe of ours, and what one pastes is written
//! only while that takes no time.

use std::collections::VecDeque;
use std::fmt;
use std::io::IoSlice;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use hidecore_desktop::wire::{self, BYTES};
use hidecore_desktop::{CLIPBOARD, FromGuest};
use rustix::event::{PollFd, PollFlags};
use rustix::fs::{FileType, fstat};
use rustix::io::{Errno, ReadWriteFlags, pwritev2, read};
use rustix::net::{SendFlags, send};
use rustix::pipe::{PipeFlags, pipe_with};
use smithay::input::Seat;
use smithay::reexports::wayland_server::Client;
use smithay::wayland::selection::data_device::{
    SelectionRequestError, clear_data_device_selection, request_data_device_client_selection,
    set_data_device_focus, set_data_device_selection,
};

use crate::app::App;

/// What programs call a text, the best first.
const KINDS: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// How long a program may take for its next piece, and the computer for its answer.
const PATIENCE: Duration = Duration::from_secs(10);

/// What programs may be pasting at once, and one of them.
const PASTES: usize = 32;
const OWN_PASTES: usize = 8;

/// Bytes that are read or written before it is somebody else's turn.
const PIECE: usize = 64 << 10;

/// What a program was offered, and when: only the last offer counts, and only the program with the
/// focus has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer(u64);

#[derive(Default)]
pub struct Clipboard {
    /// The one with the focus.
    client: Option<Client>,
    offers: u64,
    /// How often the computer had something else in it.
    changes: u64,
    /// It has a text of the computer's, and none of a program's.
    is_computers: bool,
    /// The kind of text that is to be read from who copied it.
    wants: Option<String>,
    copying: Option<Copying>,
    copied: Option<Copied>,
    copies: u64,
    /// The computer has all of what was copied last.
    is_given: bool,
    is_not_copied: bool,
    /// The numbers of what the computer has yet to be asked for.
    asks: VecDeque<u64>,
    asked: u64,
    texts: Vec<Text>,
    pastes: Vec<Paste>,
}

/// From a program.
struct Copying {
    from: OwnedFd,
    text: Vec<u8>,
    until: Instant,
}

/// To the computer.
struct Copied {
    text: String,
    sent: usize,
}

/// From the computer. More than one program may paste it.
struct Text {
    number: u64,
    change: u64,
    bytes: Vec<u8>,
    is_whole: bool,
}

/// To a program.
struct Paste {
    client: Client,
    to: OwnedFd,
    is_socket: bool,
    number: u64,
    written: usize,
    until: Instant,
}

impl fmt::Debug for Clipboard {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str("Clipboard")
    }
}

impl Clipboard {
    /// A program copied something that is of these kinds.
    pub fn is_copied(&mut self, kinds: &[String]) {
        let find = |known: &&str| kinds.iter().find(|kind| kind.eq_ignore_ascii_case(known));
        self.is_computers = false;
        self.is_given = false;
        self.is_not_copied = false;
        self.copying = None;
        self.wants = KINDS.iter().find_map(find).cloned();
    }

    /// A program pastes what the computer has. One that may not gets nothing.
    pub fn pastes(&mut self, offer: Offer, to: OwnedFd) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let own = self.pastes.iter().filter(|paste| paste.client == client);
        let is_full = self.pastes.len() >= PASTES || own.count() >= OWN_PASTES;
        if !self.is_computers || offer.0 != self.offers || is_full {
            return;
        }
        // Writing to anything else may take for ever.
        let is_socket = match fstat(&to).map(|about| FileType::from_raw_mode(about.st_mode)) {
            Ok(FileType::Fifo) => false,
            Ok(FileType::Socket) => true,
            _ => return,
        };
        let known = self.texts.iter().find(|text| text.change == self.changes);
        let number = known.map(|text| text.number).unwrap_or_else(|| {
            self.asked += 1;
            self.asks.push_back(self.asked);
            self.asked
        });
        if self.texts.iter().all(|text| text.number != number) {
            self.texts.push(Text {
                number,
                change: self.changes,
                bytes: Vec::new(),
                is_whole: false,
            });
        }
        self.pastes.push(Paste {
            client,
            to,
            is_socket,
            number,
            written: 0,
            until: Instant::now() + PATIENCE,
        });
    }

    /// The next piece of a text from the computer.
    pub fn came(&mut self, number: u64, bytes: &[u8], last: bool) -> Result<(), String> {
        let mut texts = self.texts.iter_mut();
        // Whoever asked may have given up.
        if let Some(text) = texts.find(|text| text.number == number && !text.is_whole) {
            if text.bytes.len() + bytes.len() > CLIPBOARD {
                return Err("its clipboard is too long".to_owned());
            }
            text.bytes.extend(bytes);
            text.is_whole = last;
        }
        Ok(())
    }

    /// There is no computer to give it to, or to ask.
    pub fn forget_screen(&mut self) {
        self.copying = None;
        self.copied = None;
        self.is_given = false;
        self.is_not_copied = false;
        self.wants = None;
        self.asks.clear();
        self.pastes.clear();
        self.texts.clear();
    }

    pub fn has_news(&self) -> bool {
        self.copied.is_some() || self.is_not_copied || !self.asks.is_empty()
    }

    /// Asks for what programs paste.
    pub fn ask(&mut self, out: &mut Vec<u8>) {
        for number in self.asks.drain(..) {
            wire::encode(&FromGuest::Paste { number }, &[], out);
        }
    }

    /// Writes one message's worth of text to `out`, and whatever is short.
    pub fn next(&mut self, out: &mut Vec<u8>) {
        if std::mem::take(&mut self.is_not_copied) {
            wire::encode(&FromGuest::NotCopied, &[], out);
        }
        let Some(copied) = &mut self.copied else {
            return;
        };
        let left = &copied.text.as_bytes()[copied.sent..];
        let piece = &left[..left.len().min(BYTES)];
        let last = piece.len() == left.len();
        let number = self.copies;
        wire::encode(&FromGuest::Copied { number, last }, piece, out);
        copied.sent += piece.len();
        if last {
            self.copied = None;
            self.is_given = true;
        }
    }

    /// What there is to wait for: [`Self::serve`] wants to know of each whether it is ready.
    pub fn files(&self) -> Vec<PollFd<'_>> {
        let copying = self.copying.iter();
        let copying = copying.map(|copying| PollFd::new(&copying.from, PollFlags::IN));
        let pastes = self.pastes.iter().map(|paste| {
            let has_more = self.left(paste).is_none_or(|left| !left.is_empty());
            // That nobody reads anymore is said without being asked for.
            let wants = if has_more {
                PollFlags::OUT
            } else {
                PollFlags::empty()
            };
            PollFd::new(&paste.to, wants)
        });
        copying.chain(pastes).collect()
    }

    /// Until when, at the latest.
    pub fn until(&self) -> Option<Instant> {
        let copying = self.copying.iter().map(|copying| copying.until);
        copying
            .chain(self.pastes.iter().map(|paste| paste.until))
            .min()
    }

    /// What is there to be written. `None`: nothing more comes.
    fn left(&self, paste: &Paste) -> Option<&[u8]> {
        let mut texts = self.texts.iter();
        let text = texts.find(|text| text.number == paste.number)?;
        let left = &text.bytes[paste.written..];
        (!left.is_empty() || !text.is_whole).then_some(left)
    }

    pub fn serve(&mut self, ready: &[bool]) {
        let now = Instant::now();
        let mut ready = ready.iter().copied();
        if let Some(copying) = &mut self.copying {
            if ready.next() == Some(true) {
                self.read();
            } else if copying.until <= now {
                self.copying = None;
                self.is_not_copied = true;
            }
        }
        let mut pastes = std::mem::take(&mut self.pastes);
        pastes.retain_mut(|paste| match ready.next() {
            Some(true) => self.write(paste),
            _ => paste.until > now,
        });
        self.pastes = pastes;
        let pastes = &self.pastes;
        self.texts
            .retain(|text| pastes.iter().any(|paste| paste.number == text.number));
    }

    fn read(&mut self) {
        let Some(copying) = &mut self.copying else {
            return;
        };
        let mut room = [0; PIECE];
        match read(&copying.from, &mut room) {
            Ok(0) => {
                let text = std::mem::take(&mut copying.text);
                self.copying = None;
                let text = String::from_utf8(text)
                    .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
                self.is_not_copied = text.len() > CLIPBOARD;
                if !text.is_empty() && !self.is_not_copied {
                    self.copies += 1;
                    self.copied = Some(Copied { text, sent: 0 });
                }
            }
            Ok(read) if copying.text.len() + read <= CLIPBOARD => {
                copying.text.extend(&room[..read]);
                copying.until = Instant::now() + PATIENCE;
            }
            Err(Errno::AGAIN | Errno::INTR) => {}
            _ => {
                self.copying = None;
                self.is_not_copied = true;
            }
        }
    }

    /// `false`: that was all, or nobody reads it.
    fn write(&self, paste: &mut Paste) -> bool {
        let Some(left) = self.left(paste) else {
            return false;
        };
        let piece = &left[..left.len().min(PIECE)];
        if piece.is_empty() {
            return false;
        }
        // The file is the program's as well, which could have it wait for ever: so each time it is
        // said that nobody waits.
        let written = if paste.is_socket {
            send(&paste.to, piece, SendFlags::DONTWAIT | SendFlags::NOSIGNAL)
        } else {
            let here = u64::MAX;
            pwritev2(
                &paste.to,
                &[IoSlice::new(piece)],
                here,
                ReadWriteFlags::NOWAIT,
            )
        };
        match written {
            Ok(written) => {
                paste.written += written;
                paste.until = Instant::now() + PATIENCE;
                self.left(paste).is_some()
            }
            Err(Errno::AGAIN | Errno::INTR) => true,
            Err(_) => false,
        }
    }
}

impl App {
    /// Another program has the focus, or none: what the one before was offered is worth nothing now.
    pub fn may_paste(&mut self, seat: &Seat<Self>, client: Option<Client>) {
        if self.clipboard.client == client {
            return;
        }
        set_data_device_focus(&self.display, seat, None);
        self.clipboard.client.clone_from(&client);
        if self.clipboard.is_computers {
            self.offers();
        }
        // This is when Smithay forgets what a program copied that has ended.
        set_data_device_focus(&self.display, seat, client);
        if self.clipboard.is_given && self.is_copier_gone() {
            self.has_clipboard(true);
        }
    }

    /// Whoever copied something may have ended since. The computer still has it.
    fn is_copier_gone(&self) -> bool {
        let Ok((_, to)) = pipe_with(PipeFlags::CLOEXEC) else {
            return false;
        };
        // No program calls its text nothing, so none is asked for it.
        let asked = request_data_device_client_selection(&self.seat, String::new(), to);
        matches!(asked, Err(SelectionRequestError::NoSelection))
    }

    fn offers(&mut self) {
        self.clipboard.offers += 1;
        let offer = Offer(self.clipboard.offers);
        let kinds = KINDS.map(str::to_owned).to_vec();
        set_data_device_selection(&self.display, &self.seat, kinds, offer);
    }

    /// The computer has something else in its clipboard than what a program here copied last.
    pub fn has_clipboard(&mut self, has_text: bool) {
        let clipboard = &mut self.clipboard;
        clipboard.changes += 1;
        clipboard.is_computers = has_text;
        clipboard.is_given = false;
        clipboard.wants = None;
        clipboard.copying = None;
        clipboard.copied = None;
        if has_text {
            self.offers();
        } else {
            clear_data_device_selection(&self.display, &self.seat);
        }
    }

    /// Asks for what a program copied.
    pub fn copies(&mut self) {
        let Some(kind) = self.clipboard.wants.take() else {
            return;
        };
        let pipe = pipe_with(PipeFlags::CLOEXEC);
        let pipe = pipe.and_then(|(from, to)| {
            // Of our end only: the program may not expect it of its own.
            rustix::io::ioctl_fionbio(&from, true)?;
            Ok((from, to))
        });
        let Ok((from, to)) = pipe else {
            self.clipboard.is_not_copied = true;
            return;
        };
        // If not, it is gone already.
        if request_data_device_client_selection(&self.seat, kind, to).is_ok() {
            self.clipboard.copying = Some(Copying {
                from,
                text: Vec::new(),
                until: Instant::now() + PATIENCE,
            });
        }
    }
}
