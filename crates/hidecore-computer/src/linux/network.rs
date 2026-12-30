//! The network of a whole computer: passt, which hideCore brings under the name `pasta` for its
//! containers (ADR 0028). It is the same program, and goes by what it is called.
//!
//! QEMU could do it by itself, but then the system inside reaches what listens only on this
//! computer's 127.0.0.1, under 10.0.2.2. On a Mac it does not, and here it must not either:
//! what listens there relies on that nobody else gets to it.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::io::{FdFlags, fcntl_setfd};

/// Where the system inside asks for names if this computer's server listens on its loopback,
/// as systemd-resolved does on 127.0.0.53: passt asks that one in its place. It is told of any
/// other one by its own address.
const NAMES: &str = "169.254.1.53";

/// Has passt carry what comes from `end` to this computer's network. It ends when the other end
/// is closed. Whenever it ends, `gone` is called.
pub fn start(end: OwnedFd, log: &Path, gone: impl FnOnce() + Send + 'static) -> io::Result<()> {
    fcntl_setfd(&end, FdFlags::empty())?;
    let mut command = Command::new(program());
    command
        .arg0("passt")
        .args(arguments(end.as_raw_fd()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(log)?);
    let mut child = command
        .spawn()
        .map_err(|error| io::Error::other(format!("its network cannot start: passt: {error}")))?;
    std::thread::spawn(move || {
        let _ = child.wait();
        gone();
    });
    Ok(())
}

fn arguments(end: i32) -> Vec<String> {
    let words = [
        "--foreground",
        "--quiet",
        // The gateway is not this computer's 127.0.0.1, and nothing else is.
        "--no-map-gw",
        "--map-host-loopback",
        "none",
        // Nobody gets in from outside, as on a Mac.
        "--tcp-ports",
        "none",
        "--udp-ports",
        "none",
        // Not with `--dns`: passt then takes no name server from this computer to ask.
        "--dns-forward",
        NAMES,
        "--fd",
    ];
    let end = end.to_string();
    words.map(str::to_owned).into_iter().chain([end]).collect()
}

/// hideCore's own, in the folder beside this program's, or the computer's.
fn program() -> PathBuf {
    let ours = std::env::current_exe().ok();
    let ours = ours.and_then(|exe| Some(exe.parent()?.parent()?.join("guest/pasta")));
    ours.filter(|file| file.is_file())
        .unwrap_or_else(|| "passt".into())
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, UdpSocket};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use super::*;

    const OURS: [u8; 6] = [0x52, 0x54, 0, 1, 2, 3];
    /// What the system inside asks from: any address that nobody has.
    const FROM: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 15);
    const EVERYBODY: [u8; 6] = [0xff; 6];
    const SYN: u8 = 2;
    const RST: u8 = 4;
    const ACK: u8 = 16;

    /// In the place of QEMU and of the system inside.
    struct Inside {
        stream: UnixStream,
        port: u16,
    }

    impl Inside {
        fn send(&mut self, to: [u8; 6], kind: u16, data: &[u8]) {
            // Not filled up to 60 bytes: QEMU's card does not, and older passts drop those.
            let frame = [&to[..], &OURS, &kind.to_be_bytes(), data].concat();
            let length = u32::try_from(frame.len()).unwrap().to_be_bytes();
            self.stream.write_all(&length).unwrap();
            self.stream.write_all(&frame).unwrap();
        }

        /// The next frame, or `None` once nothing comes for a while.
        fn next(&mut self) -> Option<Vec<u8>> {
            let mut length = [0; 4];
            match self.stream.read_exact(&mut length) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => return None,
                read => read.unwrap(),
            }
            let mut frame = vec![0; u32::from_be_bytes(length) as usize];
            self.stream.read_exact(&mut frame).unwrap();
            Some(frame)
        }

        /// The network card that answers for `address`.
        fn card(&mut self, address: Ipv4Addr) -> Option<[u8; 6]> {
            let question = [
                &[0, 1, 8, 0, 6, 4, 0, 1][..],
                &OURS,
                &FROM.octets(),
                &[0; 6],
                &address.octets(),
            ];
            self.send(EVERYBODY, 0x0806, &question.concat());
            loop {
                let frame = self.next()?;
                if frame[12..14] == [8, 6] && frame[28..32] == address.octets() {
                    return frame[22..28].try_into().ok();
                }
            }
        }

        /// Sends a datagram. A checksum of 0 says that there is none, which IPv4 allows.
        fn datagram(
            &mut self,
            card: [u8; 6],
            from: (Ipv4Addr, u16),
            to: (Ipv4Addr, u16),
            data: &[u8],
        ) {
            let length = u16::try_from(8 + data.len()).unwrap();
            let mut packet = vec![0x45, 0];
            packet.extend((20 + length).to_be_bytes());
            packet.extend([0, 0, 0x40, 0, 64, 17, 0, 0]);
            packet.extend(from.0.octets());
            packet.extend(to.0.octets());
            let check = sum(&[&packet]);
            packet[10..12].copy_from_slice(&check);
            packet.extend([from.1, to.1, length, 0].map(u16::to_be_bytes).concat());
            packet.extend(data);
            self.send(card, 0x0800, &packet);
        }

        /// What the next datagram from `port` holds, and the card that sent it.
        fn reply(&mut self, port: u16) -> Option<([u8; 6], Vec<u8>)> {
            loop {
                let frame = self.next()?;
                let udp = 14 + usize::from(frame[14] & 15) * 4;
                if frame[12..14] == [8, 0]
                    && frame[23] == 17
                    && frame[udp..udp + 2] == port.to_be_bytes()
                {
                    let card = frame[6..12].try_into().unwrap();
                    return Some((card, frame[udp + 8..].to_vec()));
                }
            }
        }

        /// Whether a connection is accepted at `to`.
        fn connects(&mut self, card: [u8; 6], to: SocketAddrV4) -> bool {
            self.port += 1;
            let (from, port) = (FROM.octets(), self.port.to_be_bytes());
            let mut segment = [&port[..], &to.port().to_be_bytes(), &[0, 0, 0, 1]].concat();
            segment.extend([0, 0, 0, 0, 5 << 4, SYN, 0x40, 0, 0, 0, 0, 0]);
            let to_ip = to.ip().octets();
            let sum = sum(&[&from, &to_ip, &[0, 6, 0, 20], &segment]);
            segment[16..18].copy_from_slice(&sum);
            let mut packet = vec![0x45, 0, 0, 40, 0, 0, 0x40, 0, 64, 6, 0, 0];
            packet.extend([from, to_ip].concat());
            let sum = self::sum(&[&packet]);
            packet[10..12].copy_from_slice(&sum);
            packet.extend(segment);
            self.send(card, 0x0800, &packet);
            loop {
                let Some(frame) = self.next() else {
                    return false;
                };
                let is_ours = frame[12..14] == [8, 0]
                    && frame[23] == 6
                    && frame[36..38] == port
                    && frame[34..36] == to.port().to_be_bytes();
                if is_ours && frame[47] & RST != 0 {
                    return false;
                }
                if is_ours && frame[47] & (SYN | ACK) == SYN | ACK {
                    return true;
                }
            }
        }
    }

    /// What a DHCP answer says under `code`.
    fn option(mut options: &[u8], code: u8) -> Option<&[u8]> {
        while let [this, length, rest @ ..] = options {
            let (value, after) = rest.split_at_checked(usize::from(*length))?;
            if *this == code {
                return Some(value);
            }
            options = after;
        }
        None
    }

    /// The Internet's checksum.
    fn sum(parts: &[&[u8]]) -> [u8; 2] {
        let all = parts.concat();
        let words = all.chunks(2).map(|two| {
            let second = two.get(1).copied().unwrap_or(0);
            u32::from(u16::from_be_bytes([two[0], second]))
        });
        let mut sum: u32 = words.sum();
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        (!u16::try_from(sum).unwrap()).to_be_bytes()
    }

    /// This computer's address where it leaves for others.
    fn own_address() -> Ipv4Addr {
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        // It says nothing: that only picks the way.
        socket.connect("192.0.2.200:9").unwrap();
        match socket.local_addr().unwrap().ip() {
            std::net::IpAddr::V4(address) => address,
            std::net::IpAddr::V6(_) => unreachable!("asked for IPv4"),
        }
    }

    /// What listens on 127.0.0.1 relies on that nobody but this computer's programs comes.
    #[test]
    #[ignore = "needs passt"]
    fn what_listens_on_this_computer_alone_is_not_reached() {
        let home = tempfile::tempdir().unwrap();
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        start(theirs.into(), &home.path().join("log"), || {}).unwrap();
        let mut inside = Inside {
            stream: ours,
            port: 40_000,
        };
        let alone = TcpListener::bind("127.0.0.1:0").unwrap();
        let all = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = |listener: &TcpListener| listener.local_addr().unwrap().port();
        let (alone, all) = (port(&alone), port(&all));

        let own = own_address();
        let [a, b, c, _] = own.octets();
        // It answers for all others, but not for this one, which it gives to the system inside.
        let gateway = Ipv4Addr::new(a, b, c, 1);
        let card = inside.card(gateway).expect("an answer");
        // As from any other computer: that shows that this test would see it.
        assert!(inside.connects(card, SocketAddrV4::new(own, all)));
        for address in [
            own,
            gateway,
            Ipv4Addr::new(a, b, c, 2),
            Ipv4Addr::new(10, 0, 2, 2),
            Ipv4Addr::new(169, 254, 1, 1),
            NAMES.parse().unwrap(),
            Ipv4Addr::LOCALHOST,
        ] {
            let reached = inside.connects(card, SocketAddrV4::new(address, alone));
            assert!(!reached, "by {address}");
        }
    }

    /// Without that the system inside reaches every address and no name.
    #[test]
    #[ignore = "needs passt and a name server"]
    fn the_name_server_that_is_told_of_answers() {
        let home = tempfile::tempdir().unwrap();
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        start(theirs.into(), &home.path().join("log"), || {}).unwrap();
        let mut inside = Inside {
            stream: ours,
            port: 40_000,
        };
        // DHCP, as a system that has just started asks it, for the name servers.
        let mut ask = vec![1, 1, 6, 0, 1, 2, 3, 4, 0, 0, 0x80, 0];
        ask.extend([0; 16]);
        ask.extend(OURS);
        ask.resize(236, 0);
        ask.extend([99, 130, 83, 99, 53, 1, 1, 55, 1, 6, 255]);
        let everywhere = (Ipv4Addr::BROADCAST, 67);
        inside.datagram(EVERYBODY, (Ipv4Addr::UNSPECIFIED, 68), everywhere, &ask);
        let (card, offer) = inside.reply(67).expect("an offer");
        let address = |bytes: &[u8]| Ipv4Addr::from(<[u8; 4]>::try_from(&bytes[..4]).unwrap());
        let own = address(&offer[16..]);
        let server = address(option(&offer[240..], 6).expect("a name server"));

        // The address of localhost, which every name server knows without asking another.
        let mut question = vec![0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        question.extend(b"\x09localhost\0\0\x01\0\x01");
        inside.datagram(card, (own, 40_000), (server, 53), &question);
        let (_, answer) = inside.reply(53).expect("an answer");
        assert_eq!(answer[..2], question[..2]);
    }
}
