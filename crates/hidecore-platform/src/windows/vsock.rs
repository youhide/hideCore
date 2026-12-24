//! Sockets into a virtual machine of this computer, `AF_HYPERV` in Windows' words: vsock
//! on the Linux side. Only the user who runs the VM and the system may connect.

use std::io;
use std::net::TcpStream;
use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinSock::{
    INVALID_SOCKET, SOCK_STREAM, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSADATA,
    WSAENOBUFS, WSASocketW, WSAStartup, connect as connect_socket, setsockopt,
};
use windows_sys::core::GUID;

const AF_HYPERV: u16 = 34;
const HV_PROTOCOL_RAW: i32 = 1;
/// The option for how long connecting may take, in milliseconds.
const HVSOCKET_CONNECT_TIMEOUT: i32 = 1;

/// What stands for port 0 of vsock. The port takes the place of the first eight digits.
const PORTS: u128 = 0x0000_0000_facb_11e6_bd58_6400_6a79_86d3;

/// `SOCKADDR_HV`.
#[repr(C)]
struct Address {
    family: u16,
    reserved: u16,
    vm: GUID,
    service: GUID,
}

/// Connects to `port` in the VM with this ID. The stream is no TCP, but does all that one
/// does which is not about addresses: it reads, writes, and closes each way by itself.
///
/// A port where nobody listens is not refused: without `limit` it took 30 s to say so.
///
/// Where many connect at once some are refused, because a queue is full. It empties within
/// milliseconds, so they try again until `limit`, as TCP would have them wait.
pub fn connect(vm: &str, port: u32, limit: Duration) -> io::Result<TcpStream> {
    let vm = id(vm).ok_or_else(|| io::Error::other(format!("no ID of a VM: {vm:?}")))?;
    begin()?;
    let until = Instant::now() + limit;
    let mut wait = Duration::from_millis(2);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match once(vm, port, left.max(Duration::from_millis(1))) {
            Err(error) if error.raw_os_error() == Some(WSAENOBUFS) && wait < left => {
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn once(vm: u128, port: u32, limit: Duration) -> io::Result<TcpStream> {
    // SAFETY: the pointers may be null, and a socket that comes back is ours alone.
    let stream = unsafe {
        let socket = WSASocketW(
            AF_HYPERV.into(),
            SOCK_STREAM,
            HV_PROTOCOL_RAW,
            ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        );
        if socket == INVALID_SOCKET {
            return Err(io::Error::last_os_error());
        }
        TcpStream::from_raw_socket(socket as RawSocket)
    };
    let address = Address {
        family: AF_HYPERV,
        reserved: 0,
        vm: GUID::from_u128(vm),
        service: GUID::from_u128(service(port)),
    };
    let limit = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: the option is a number of this size, which is there until the call is over.
    let limited = unsafe {
        setsockopt(
            stream.as_raw_socket() as usize,
            HV_PROTOCOL_RAW,
            HVSOCKET_CONNECT_TIMEOUT,
            (&raw const limit).cast(),
            size_of::<u32>() as i32,
        )
    };
    if limited != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the address is one of this family, of this size, and there until the call is
    // over; the socket is open.
    let result = unsafe {
        connect_socket(
            stream.as_raw_socket() as usize,
            (&raw const address).cast(),
            size_of::<Address>() as i32,
        )
    };
    if result == 0 {
        Ok(stream)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Has Winsock ready, which Rust's library sees to only for its own sockets.
fn begin() -> io::Result<()> {
    static BEGUN: OnceLock<i32> = OnceLock::new();
    let result = *BEGUN.get_or_init(|| {
        let mut data = WSADATA::default();
        // SAFETY: it fills what it is given. It is never ended: the process ends first.
        unsafe { WSAStartup(0x202, &raw mut data) }
    });
    match result {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

fn service(port: u32) -> u128 {
    PORTS | u128::from(port) << 96
}

/// An ID as people write it, with or without braces.
fn id(text: &str) -> Option<u128> {
    let digits: String = text
        .trim()
        .trim_matches(['{', '}'])
        .chars()
        .filter(|c| *c != '-')
        .collect();
    let all = digits.len() == 32 && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    all.then(|| u128::from_str_radix(&digits, 16).ok())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        let text = "{0CB41F0B-FD26-4A41-8370-DCCB048E216E}";
        assert_eq!(id(text), Some(0x0cb4_1f0b_fd26_4a41_8370_dccb_048e_216e));
        assert_eq!(id(&text.to_lowercase()[1..37]), id(text));
        for none in ["", "0cb41f0b", "+cb41f0b-fd26-4a41-8370-dccb048e216e"] {
            assert_eq!(id(none), None);
        }
        let port = 0x0000_c350_facb_11e6_bd58_6400_6a79_86d3;
        assert_eq!(service(50_000), port);
    }

    #[test]
    fn nobody_is_in_a_vm_that_is_not_there() {
        let nowhere = "00000000-0000-0000-0000-000000000001";
        assert!(connect(nowhere, 1024, Duration::from_secs(1)).is_err());
    }
}
