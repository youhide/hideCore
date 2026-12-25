//! What one program may take, so that it cannot end the compositor for all the others.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use hidecore_desktop::WINDOWS;
use smithay::reexports::wayland_server::backend::protocol::ProtocolError;
use smithay::reexports::wayland_server::{Client, DisplayHandle};

use crate::app::program;
use crate::line::{DISPLAY, NO_MEMORY};

/// Surfaces of a program: windows, what lies on them, and cursors. A program can put each on the
/// one before, and whoever goes through them goes that deep.
pub const SURFACES: usize = 1024;

/// Pools of shared memory. Each is an open file here.
pub const POOLS: usize = 512;

/// Windows of a program, of those that the screen takes at all.
pub const OWN_WINDOWS: usize = WINDOWS / 4;

/// What is taken of something there is only so much of.
#[derive(Debug, Default)]
pub struct Count(Arc<AtomicUsize>);

impl Count {
    pub fn now(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }

    fn take(&self, much: usize, most: usize) -> Option<Share> {
        // Nobody else counts at the same time.
        let sum = self.now().checked_add(much).filter(|sum| *sum <= most)?;
        self.0.store(sum, Ordering::Relaxed);
        let of = self.0.clone();
        Some(Share { of, much })
    }
}

/// Gives back what was taken as it goes.
#[derive(Debug)]
pub struct Share {
    of: Arc<AtomicUsize>,
    much: usize,
}

impl Drop for Share {
    fn drop(&mut self) {
        self.of.fetch_sub(self.much, Ordering::Relaxed);
    }
}

/// How much memory there is for pictures: for those of all programs, and half of it for one.
#[derive(Debug)]
pub struct Room {
    most: usize,
    taken: Count,
}

impl Room {
    /// A quarter of the computer's, or so many bytes.
    pub fn new(said: Option<usize>) -> Self {
        let about = rustix::system::sysinfo();
        let bytes = u64::from(about.mem_unit) * about.totalram;
        Self {
            most: said.unwrap_or(usize::try_from(bytes / 4).unwrap_or(usize::MAX)),
            taken: Count::default(),
        }
    }
}

/// What a program has taken.
#[derive(Debug, Default)]
pub struct Taken {
    pub surfaces: Count,
    pub pools: Count,
    pictures: Count,
    /// Files that came for a pool, from the first one on.
    pub files: AtomicUsize,
    /// Why it was thrown out.
    pub why: OnceLock<&'static str>,
}

impl Taken {
    pub fn surface(&self) -> Option<Share> {
        self.surfaces.take(1, SURFACES)
    }

    pub fn pool(&self) -> Option<Share> {
        self.pools.take(1, POOLS)
    }

    /// Memory for a picture.
    pub fn picture(&self, bytes: usize, room: &Room) -> Option<[Share; 2]> {
        let own = self.pictures.take(bytes, room.most / 2)?;
        Some([own, room.taken.take(bytes, room.most)?])
    }
}

/// Ends the connection of a program that wants more than it may have, or that says what no program
/// says by mistake. It is told why as it goes.
pub fn throw_out(client: &Client, display: &DisplayHandle, why: &'static str) {
    if program(client).taken.why.set(why).is_ok() {
        eprintln!("hidecore-compositor: a program was thrown out: {why}");
    }
    let error = ProtocolError {
        code: NO_MEMORY,
        object_id: DISPLAY,
        object_interface: "wl_display".to_owned(),
        message: why.to_owned(),
    };
    client.kill(display, error);
}
