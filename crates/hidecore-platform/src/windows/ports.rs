//! The ports that programs have.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedUdpTable, MIB_UDP6ROW, MIB_UDPROW, UDP_TABLE_BASIC,
};
use windows_sys::Win32::Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6};

/// Whether a program has a UDP port, on any address of this computer.
pub fn has_udp(port: u16) -> io::Result<bool> {
    // Of each row the port is the last word.
    let has = |family, row: usize| {
        let table = udp_table(family)?;
        let (count, rows) = table.split_first().unwrap_or((&0, &[]));
        let mut rows = rows.chunks_exact(row / 4).take(*count as usize);
        Ok::<_, io::Error>(rows.any(|row| row.last().is_some_and(|last| here(*last) == port)))
    };
    Ok(has(AF_INET, size_of::<MIB_UDPROW>())? || has(AF_INET6, size_of::<MIB_UDP6ROW>())?)
}

/// The first two bytes have it, in the network's order.
fn here(port: u32) -> u16 {
    let [high, low, ..] = port.to_ne_bytes();
    u16::from_be_bytes([high, low])
}

/// How many rows there are, and then the rows, which are all of whole words.
fn udp_table(family: ADDRESS_FAMILY) -> io::Result<Vec<u32>> {
    let mut table: Vec<u32> = Vec::new();
    let mut size = 0;
    // It may grow between two calls.
    for _ in 0..8 {
        let place = if table.is_empty() {
            null_mut()
        } else {
            table.as_mut_ptr()
        };
        // SAFETY: the call writes no more than `size` bytes, which there are, and says in it how many
        // it wants. With none it only says that.
        let result = unsafe {
            let family = family.into();
            GetExtendedUdpTable(place.cast(), &mut size, 0, family, UDP_TABLE_BASIC, 0)
        };
        match result {
            NO_ERROR => return Ok(table),
            ERROR_INSUFFICIENT_BUFFER => {
                table = vec![0u32; (size as usize).div_ceil(4)];
                size = u32::try_from(table.len() * 4).map_err(io::Error::other)?;
            }
            error => return Err(io::Error::from_raw_os_error(error.cast_signed())),
        }
    }
    Err(io::Error::other("the ports in use change too fast"))
}
