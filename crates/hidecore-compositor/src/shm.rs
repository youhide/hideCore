//! Pictures of programs, in memory that they share: `wl_shm`.
//!
//! Smithay's own has the memory mapped, where a program can change or shorten it while it is looked
//! at. This one reads it as the file that it also is, into memory of ours. It takes one copy, which
//! is needed anyway, and no `unsafe`.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hidecore_desktop::picture::PIXEL;
use hidecore_desktop::{PIXELS, SIDE};
use rustix::fs::{FileType, fstat, fstatfs};
use smithay::reexports::wayland_server::protocol::wl_buffer::{self, WlBuffer};
use smithay::reexports::wayland_server::protocol::wl_shm::{self, Format, WlShm};
use smithay::reexports::wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};

use crate::app::{App, program};
use crate::limits::{Share, throw_out};
use crate::rect::Rect;

/// Where shared memory may be: in memory, which is where every toolkit has it, and on the guest's
/// disk. Reading from anything else could wait for ever, or for as long as a program likes: a folder
/// that is the computer's, most of `/proc`, and what a container lays over any of these.
const PLACES: [i64; 3] = [
    // tmpfs, and what `memfd_create` makes.
    0x0102_1994,
    // hugetlbfs.
    0x9584_58f6,
    // ext4.
    0xef53,
];

pub struct Pool {
    file: OwnedFd,
    size: AtomicU64,
    /// One of those that the program may have.
    _share: Share,
}

/// A picture of a program's.
pub struct Shared {
    pool: Arc<Pool>,
    offset: u64,
    stride: u64,
    pub width: u32,
    pub height: u32,
    /// The fourth byte of each pixel means nothing.
    pub opaque: bool,
}

impl Shared {
    /// Reads `rect`, which is in the picture, to where it is in `pixels`, the whole picture without
    /// room between its rows. `false`: the memory is not there.
    pub fn read(&self, rect: Rect, pixels: &mut [u8]) -> bool {
        let row = self.width as usize * PIXEL;
        let (left, length) = (rect.x as usize * PIXEL, rect.width as usize * PIXEL);
        let rows = pixels.chunks_exact_mut(row).enumerate();
        for (y, all) in rows.skip(rect.y as usize).take(rect.height as usize) {
            let from = self.offset + y as u64 * self.stride + left as u64;
            let to = &mut all[left..][..length];
            if !read_at(&self.pool.file, to, from) {
                return false;
            }
            if self.opaque {
                for pixel in to.as_chunks_mut::<PIXEL>().0 {
                    pixel[3] = 255;
                }
            }
        }
        true
    }
}

fn read_at(file: &OwnedFd, mut to: &mut [u8], mut from: u64) -> bool {
    while !to.is_empty() {
        match rustix::io::pread(file, &mut *to, from) {
            Ok(0) => return false,
            Ok(read) => {
                to = &mut to[read..];
                from += read as u64;
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return false,
        }
    }
    true
}

impl GlobalDispatch<WlShm, ()> for App {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        new: New<WlShm>,
        (): &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(new, ());
        shm.format(Format::Argb8888);
        shm.format(Format::Xrgb8888);
    }
}

impl Dispatch<WlShm, ()> for App {
    fn request(
        _: &mut Self,
        client: &Client,
        shm: &WlShm,
        request: wl_shm::Request,
        (): &(),
        display: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, size } = request {
            let Ok(size @ 1..) = u64::try_from(size) else {
                shm.post_error(wl_shm::Error::InvalidStride, "a pool of nothing");
                return;
            };
            program(client).taken.files.fetch_add(1, Ordering::Relaxed);
            let is_file = fstat(&fd)
                .is_ok_and(|about| FileType::from_raw_mode(about.st_mode) == FileType::RegularFile);
            let is_place = |about: rustix::fs::StatFs| PLACES.contains(&about.f_type);
            if !is_file || !fstatfs(&fd).is_ok_and(is_place) {
                let error = "neither memory nor a file on the disk: memfd_create makes some";
                shm.post_error(wl_shm::Error::InvalidFd, error);
                return;
            }
            let Some(share) = program(client).taken.pool() else {
                throw_out(client, display, "too many pools of shared memory");
                return;
            };
            let pool = Pool {
                file: fd,
                size: size.into(),
                _share: share,
            };
            init.init(id, Arc::new(pool));
        }
    }
}

impl Dispatch<WlShmPool, Arc<Pool>> for App {
    fn request(
        _: &mut Self,
        _: &Client,
        resource: &WlShmPool,
        request: wl_shm_pool::Request,
        pool: &Arc<Pool>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_shm_pool::Request::CreateBuffer {
                id,
                offset,
                width,
                height,
                stride,
                format,
            } => {
                let opaque = match format {
                    WEnum::Value(Format::Argb8888) => false,
                    WEnum::Value(Format::Xrgb8888) => true,
                    _ => {
                        let error = "only argb8888 and xrgb8888";
                        resource.post_error(wl_shm::Error::InvalidFormat, error);
                        return;
                    }
                };
                let size = pool.size.load(Ordering::Relaxed);
                match shared(pool, size, [offset, width, height, stride], opaque) {
                    Some(shared) => {
                        init.init(id, shared);
                    }
                    None => {
                        let error = "a picture that is not in its pool, or too large";
                        resource.post_error(wl_shm::Error::InvalidStride, error);
                    }
                }
            }
            wl_shm_pool::Request::Resize { size } => {
                // It may only grow.
                let size = u64::try_from(size).unwrap_or(0);
                pool.size.fetch_max(size, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

fn shared(
    pool: &Arc<Pool>,
    size: u64,
    [offset, width, height, stride]: [i32; 4],
    opaque: bool,
) -> Option<Shared> {
    let side = |side: i32| {
        u32::try_from(side)
            .ok()
            .filter(|side| (1..=SIDE).contains(side))
    };
    let (width, height) = (side(width)?, side(height)?);
    let (offset, stride) = (u64::try_from(offset).ok()?, u64::try_from(stride).ok()?);
    let row = u64::from(width) * PIXEL as u64;
    let ends = offset + stride * u64::from(height - 1) + row;
    (stride >= row && ends <= size && width * height <= PIXELS).then(|| Shared {
        pool: pool.clone(),
        offset,
        stride,
        width,
        height,
        opaque,
    })
}

impl Dispatch<WlBuffer, Shared> for App {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlBuffer,
        _: wl_buffer::Request,
        _: &Shared,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // It can only be destroyed, and what was read of it is ours.
    }
}
