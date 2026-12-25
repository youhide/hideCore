//! What the device says of itself, and what it is told, on the endpoint that every USB device
//! has. The numbers are those of USB 2.0, chapter 9, and of the class for communication
//! devices (CDC 1.2, and its subclass PSTN 1.2 for the serial settings).

use crate::{Identity, Parity, Settings, Stop};

/// How fast the device is, for the kernel: "full speed", which is 12 Mbit/s. No faster one is needed,
/// and the driver has 20 packets in a write and 16 writes on the way: with the 64 bytes that are the
/// most here that is 20 KB. With the packets of a faster device it would be 160.
pub const SPEED: u32 = 2;

const PACKET: u8 = 64;

/// Where Linux waits to hear of changes. It does so for as long as a program has the port open.
pub const NOTES: u32 = 3;
/// Where the bytes go, one number for both ways.
pub const BYTES: u32 = 1;

/// The most characters in a text: its length is one byte, and each takes two.
const TEXT: usize = 126;

/// What a request on endpoint 0 comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// The bytes that were asked for.
    Say(Vec<u8>),
    /// It is done.
    Fine,
    /// The port has to be set.
    Set(Settings),
    /// The line has to be held down, or let go.
    Hold(bool),
    /// The device knows nothing of that.
    Refuse,
}

pub fn reply(setup: [u8; 8], data: &[u8], who: &Identity, settings: Settings) -> Reply {
    let [kind, request, low, high, ..] = setup;
    let value = u16::from_le_bytes([low, high]);
    match (kind, request) {
        // GET_DESCRIPTOR
        (0x80, 6) => descriptor(high, low, who).map_or(Reply::Refuse, Reply::Say),
        // GET_STATUS, of the device, an interface or an endpoint
        (0x80..=0x82, 0) => Reply::Say(vec![0, 0]),
        // GET_CONFIGURATION and GET_INTERFACE
        (0x80, 8) => Reply::Say(vec![1]),
        (0x81, 10) => Reply::Say(vec![0]),
        // CLEAR_FEATURE, SET_CONFIGURATION and SET_INTERFACE
        (0..=2, 1) | (0, 9) | (1, 11) => Reply::Fine,
        // SET_LINE_CODING
        (0x21, 0x20) => coding(data, settings).map_or(Reply::Refuse, Reply::Set),
        // GET_LINE_CODING
        (0xa1, 0x21) => Reply::Say(coded(&settings).to_vec()),
        // SET_CONTROL_LINE_STATE
        (0x21, 0x22) => Reply::Set(Settings {
            dtr: value & 1 != 0,
            rts: value & 2 != 0,
            ..settings
        }),
        // SEND_BREAK, for so many milliseconds. Linux only says when it begins and ends.
        (0x21, 0x23) => match value {
            0 => Reply::Hold(false),
            u16::MAX => Reply::Hold(true),
            _ => Reply::Refuse,
        },
        _ => Reply::Refuse,
    }
}

fn descriptor(kind: u8, index: u8, who: &Identity) -> Option<Vec<u8>> {
    match (kind, index) {
        (1, 0) => {
            let mut device = vec![18, 1, 0x00, 0x02, 2, 0, 0, PACKET];
            device.extend(who.vendor.to_le_bytes());
            device.extend(who.product.to_le_bytes());
            // Its version, its three texts, and how many configurations there are.
            device.extend([0x00, 0x01, 1, 2, 3, 1]);
            Some(device)
        }
        (2, 0) => Some(configuration()),
        // The languages of the texts: English.
        (3, 0) => Some(vec![4, 3, 0x09, 0x04]),
        (3, 1) => Some(text(&who.maker)),
        (3, 2) => Some(text(&who.name)),
        (3, 3) => Some(text(&who.serial)),
        _ => None,
    }
}

fn text(of: &str) -> Vec<u8> {
    let of = of.chars().filter(|c| !c.is_control());
    let mut units: Vec<u16> = Vec::new();
    for c in of {
        let mut pair = [0; 2];
        let pair = c.encode_utf16(&mut pair);
        // Not half of one.
        if units.len() + pair.len() > TEXT {
            break;
        }
        units.extend_from_slice(pair);
    }
    let mut text = vec![2 + 2 * units.len() as u8, 3];
    text.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    text
}

fn configuration() -> Vec<u8> {
    let endpoint = |address: u32, listens: bool, kind: u8, every: u8| {
        let address = address as u8 | if listens { 0x80 } else { 0 };
        [7, 5, address, kind, PACKET, 0, every]
    };
    let parts: [&[u8]; 9] = [
        // The interface for what is said about the port, with commands as modems have them.
        &[9, 4, 0, 0, 1, 2, 2, 1, 0],
        // CDC 1.10. No calls are managed. It has settings, lines and breaks. Its bytes are at
        // the interface 1.
        &[5, 0x24, 0, 0x10, 0x01],
        &[5, 0x24, 1, 0, 1],
        &[4, 0x24, 2, 6],
        &[5, 0x24, 6, 0, 1],
        &endpoint(NOTES, true, 3, 16),
        // The interface for the bytes.
        &[9, 4, 1, 0, 2, 10, 0, 0, 0],
        &endpoint(BYTES, true, 2, 0),
        &endpoint(BYTES, false, 2, 0),
    ];
    let parts = parts.concat();
    let [low, high] = (9 + parts.len() as u16).to_le_bytes();
    // Two interfaces, and 100 mA from nowhere.
    let mut all = vec![9, 2, low, high, 2, 1, 0, 0x80, 50];
    all.extend(parts);
    all
}

fn coding(data: &[u8], before: Settings) -> Option<Settings> {
    let [a, b, c, d, stop, parity, bits] = *data.first_chunk()?;
    let speed = u32::from_le_bytes([a, b, c, d]);
    let settings = Settings {
        speed,
        bits,
        parity: match parity {
            0 => Parity::None,
            1 => Parity::Odd,
            2 => Parity::Even,
            3 => Parity::Mark,
            4 => Parity::Space,
            _ => return None,
        },
        stop: match stop {
            0 => Stop::One,
            1 => Stop::OneAndAHalf,
            2 => Stop::Two,
            _ => return None,
        },
        ..before
    };
    (speed > 0 && (5..=8).contains(&bits)).then_some(settings)
}

fn coded(settings: &Settings) -> [u8; 7] {
    let [a, b, c, d] = settings.speed.to_le_bytes();
    let stop = match settings.stop {
        Stop::One => 0,
        Stop::OneAndAHalf => 1,
        Stop::Two => 2,
    };
    let parity = match settings.parity {
        Parity::None => 0,
        Parity::Odd => 1,
        Parity::Even => 2,
        Parity::Mark => 3,
        Parity::Space => 4,
    };
    [a, b, c, d, stop, parity, settings.bits]
}
