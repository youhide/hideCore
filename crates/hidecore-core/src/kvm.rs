//! Whether containers may open the computer's `/dev/kvm`, which those that ask for it get as
//! it is (ADR 0028). Root of a container is the user, but without the user's groups: a device
//! that is only open to the group `kvm` refuses it, although it lets the user in.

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
