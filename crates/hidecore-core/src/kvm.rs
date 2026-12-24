//! Whether containers may open the computer's `/dev/kvm`, which those that ask for it get as
//! it is (ADR 0028). Root of a container is the user, but without the user's groups: a device
//! that is only open to the group `kvm` refuses it, although it lets the user in.
//!
//! And whether Linux machines may, which get it by a switch (ADR 0041). On Linux their users
//! are others to the computer, so it lets them in only if it lets everybody in.

use serde::{Deserialize, Serialize};

pub const DEVICE: &str = "/dev/kvm";

/// The parts of an ACL that a user can match, as the kernel numbers them.
mod tag {
    pub const USER: u16 = 0x02;
    pub const OWN_GROUP: u16 = 0x04;
    pub const GROUP: u16 = 0x08;
    pub const MASK: u16 = 0x10;
}

/// Reading and writing, among the three bits of a permission.
const BOTH: u32 = 0o6;

/// Whose a device is, and who may open it.
pub struct Device<'a> {
    pub owner: u32,
    pub group: u32,
    pub mode: u32,
    /// Its attribute `system.posix_acl_access`, if it has one.
    pub acl: Option<&'a [u8]>,
}

impl Device<'_> {
    /// Whether every user may read and write it.
    pub fn lets_everybody(&self) -> bool {
        self.mode & BOTH == BOTH
    }

    /// Whether a process of `user` that is in no group but `group` may read and write it.
    pub fn lets(&self, user: u32, group: u32) -> bool {
        let may = |bits: u32| bits & BOTH == BOTH;
        let (owners, groups, others) = (self.mode >> 6, self.mode >> 3, self.mode);
        if self.owner == user {
            return may(owners);
        }
        let Some(entries) = self.acl.and_then(entries) else {
            return may(if self.group == group { groups } else { others });
        };
        let mask = entries.iter().find(|entry| entry.0 == tag::MASK);
        let mask = mask.map_or(0o7, |entry| entry.1);
        if let Some(own) = entries.iter().find(|e| e.0 == tag::USER && e.2 == user) {
            return may(own.1 & mask);
        }
        let mut in_one = entries
            .iter()
            .filter(|entry| match entry.0 {
                tag::OWN_GROUP => self.group == group,
                tag::GROUP => entry.2 == group,
                _ => false,
            })
            .map(|entry| may(entry.1 & mask))
            .peekable();
        if in_one.peek().is_some() {
            return in_one.any(|may| may);
        }
        may(others)
    }
}

/// The kind, the permission and the number of each, or none if it is not as the kernel
/// writes it.
fn entries(acl: &[u8]) -> Option<Vec<(u16, u32, u32)>> {
    let (version, entries) = acl.split_first_chunk::<4>()?;
    let (entries, []) = entries.as_chunks::<8>() else {
        return None;
    };
    let entry = |bytes: &[u8; 8]| {
        let [a, b, c, d, id @ ..] = *bytes;
        let (tag, may) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
        (tag, may.into(), u32::from_le_bytes(id))
    };
    (u32::from_le_bytes(*version) == 2).then(|| entries.iter().map(entry).collect())
}

/// What to say where it does not.
pub const REFUSED: &str = "A container that asks for /dev/kvm cannot open it: containers do not \
    get your groups, and it is not open to you yourself. `sudo setfacl -m u:$USER:rw /dev/kvm` \
    changes that at once, until this computer restarts.";

/// Why a Linux machine cannot run virtual machines on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lacks {
    /// There is no device that works, on Linux.
    Device,
    /// The device is there, but not for every user.
    Permission,
    /// The VM of WSL has none.
    Wsl,
    /// macOS offers it to nobody on this processor.
    Intel,
    /// It could be, and hideCore does not do it yet.
    Mac,
}

/// What an administrator would do about [`Lacks::Permission`].
pub const OPEN_TO_ALL: [&str; 3] = [
    "echo 'KERNEL==\"kvm\", MODE=\"0666\"' | sudo tee /etc/udev/rules.d/99-kvm.rules",
    "sudo udevadm control --reload",
    "sudo udevadm trigger --name-match=kvm",
];

impl Lacks {
    pub fn why(self) -> &'static str {
        match self {
            Self::Device => {
                "This computer has no /dev/kvm that works. Its processor lacks what virtual \
                 machines need, or it is turned off in the firmware (BIOS)."
            }
            Self::Permission => {
                "On this computer /dev/kvm is for a group only, and the users of a Linux machine \
                 are not in it. An administrator can open it with the commands below: to every \
                 user of the computer, not only to you."
            }
            Self::Wsl => {
                "The VM of WSL has no /dev/kvm. That takes Windows 11, a processor that can, and \
                 no `nestedVirtualization=false` in .wslconfig."
            }
            Self::Intel => {
                "macOS does not let virtual machines run in another on a Mac with an Intel \
                 processor."
            }
            Self::Mac => "hideCore cannot do this on a Mac yet.",
        }
    }

    /// The commands that [`Self::why`] speaks of.
    pub fn commands(self) -> &'static [&'static str] {
        match self {
            Self::Permission => &OPEN_TO_ALL,
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KVM: u32 = 104;
    const USER: u32 = 1000;

    fn device(mode: u32, acl: Option<&[u8]>) -> Device<'_> {
        Device {
            owner: 0,
            group: KVM,
            mode,
            acl,
        }
    }

    #[test]
    fn without_an_acl_the_mode_says_it() {
        assert!(device(0o666, None).lets(USER, USER));
        assert!(!device(0o660, None).lets(USER, USER));
        // Whose own group it is.
        assert!(device(0o660, None).lets(USER, KVM));
        assert!(!device(0o606, None).lets(USER, KVM));
        // As on Windows, where the box's owner has a device of its own.
        let own = Device {
            owner: USER,
            ..device(0o600, None)
        };
        assert!(own.lets(USER, USER) && !own.lets(1001, 1001));
    }

    #[test]
    fn a_machine_gets_in_only_with_everybody() {
        assert!(device(0o666, None).lets_everybody());
        for mode in [0o660, 0o664, 0o600] {
            assert!(!device(mode, None).lets_everybody());
        }
        // Only where there is something to do are there commands.
        let all = [
            Lacks::Device,
            Lacks::Permission,
            Lacks::Wsl,
            Lacks::Intel,
            Lacks::Mac,
        ];
        for lacks in all {
            let speaks_of_them = lacks.why().contains("commands below");
            assert_eq!(speaks_of_them, !lacks.commands().is_empty(), "{lacks:?}");
        }
    }

    #[test]
    fn an_acl_names_the_user() {
        // As systemd gives it to who sits at the computer.
        let given = |mask: u8| {
            let mut acl = vec![2, 0, 0, 0];
            for [tag, may, id] in [[1, 6, 0xff], [2, 6, 0], [4, 6, 0xff], [0x10, mask, 0xff]] {
                acl.extend([tag, 0, may, 0]);
                match id {
                    0 => acl.extend(USER.to_le_bytes()),
                    _ => acl.extend([0xff; 4]),
                }
            }
            acl.extend([0x20, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
            acl
        };
        let acl = given(6);
        assert!(device(0o660, Some(&acl)).lets(USER, USER));
        assert!(!device(0o660, Some(&acl)).lets(1001, 1001));
        assert!(device(0o660, Some(&acl)).lets(1001, KVM));
        assert!(!device(0o640, Some(&given(4))).lets(USER, USER));
        // One that is not understood says nothing.
        assert!(!device(0o660, Some(&acl[..9])).lets(USER, USER));
    }
}
