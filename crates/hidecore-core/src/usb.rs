//! What is plugged into this computer and can go to Linux (ADR 0046): so far serial ports, on
//! macOS.

use serde::{Deserialize, Serialize};

/// It, and whether the user wants it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usb {
    /// This computer can. Without that there is nothing to turn on.
    pub can: bool,
    /// Turned on. Off, nobody looks at what is plugged in.
    pub wanted: bool,
    pub devices: Vec<Device>,
}

/// A serial port that is plugged in, or that Linux is to have when it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The same one after it was plugged in again: at any socket if it has a serial number, else
    /// at the same one.
    pub id: String,
    /// Its name in Linux, which stays the same as the ID does. Not known of one that is not
    /// plugged in.
    pub link: Option<String>,
    /// How it calls itself. That of one which is not plugged in is its ID.
    pub name: String,
    pub maker: String,
    pub serial: String,
    /// The numbers of the maker and of the product. 0 for one that is not plugged in.
    pub vendor: u16,
    pub product: u16,
    /// The computer's file for it, where it is plugged in.
    pub file: Option<String>,
    /// Linux is to have it whenever it is plugged in.
    pub given: bool,
    pub at: At,
    /// Why Linux lost it the last time.
    pub trouble: Option<String>,
}

/// Who has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum At {
    /// This computer, or nobody.
    #[default]
    Here,
    /// Linux sees it. This computer's programs can have it as long as none there has it open.
    Linux { open: bool },
}

/// Where the names are, which `docker run --device` takes.
pub const NAMES: &str = "/dev/serial/by-id";

/// Said to who asks for it where [`Usb::can`] is off.
pub const ONLY_MAC: &str = "only on a Mac can a serial port be given to Linux by hideCore";

impl Device {
    /// Its file in Linux, while it is there.
    pub fn there(&self) -> Option<String> {
        let link = self.link.as_ref().filter(|_| self.at != At::Here)?;
        Some(format!("{NAMES}/{link}"))
    }

    /// A program in Linux has it open.
    pub fn is_open(&self) -> bool {
        matches!(self.at, At::Linux { open: true })
    }
}
