//! Which user IDs a machine has, where it runs and on the disk.
//!
//! In the VM each has a million that nobody else has, and its files keep the
//! IDs their distribution gave them: the mount translates (ADR 0023). In the box
//! on Linux such a mount is not to be had. There each has 65,536 of its own, and
//! its files belong to those on the disk, too (ADR 0031).
//!
//! The user of the computer is in a machine only if it is given a folder, as its
//! user: only so can it write there as the user.

use std::fs;
use std::io;
use std::path::Path;

use hidecore_core::subids;
use rustix::thread::UnshareFlags;
use serde::{Deserialize, Serialize};

use crate::root::Root;
use crate::users::USER;

/// What a machine has of its own, besides its users and its processes.
pub const NAMESPACES: UnshareFlags = UnshareFlags::NEWNS
    .union(UnshareFlags::NEWUTS)
    .union(UnshareFlags::NEWIPC)
    .union(UnshareFlags::NEWNET)
    .union(UnshareFlags::NEWCGROUP);

/// How many a machine has in the VM.
const IN_THE_VM: u32 = 1 << 20;

/// The box's root, who is the user of the computer.
const HOST_USER: u32 = 0;

/// Whose the files of a machine's user are on the disk: on Linux they follow whom
/// that user is (ADR 0031).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    #[default]
    Machine,
    Host,
    /// They were being changed.
    Either,
}

impl Owner {
    pub fn is_usual(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ids {
    /// Its root's, outside.
    first: u32,
    count: u32,
    /// Whether its user is the computer's.
    host_user: bool,
    /// Whether its files have these on the disk.
    on_disk: bool,
}

impl Ids {
    /// Those of the machine with this number. `given`: whether it gets any of the
    /// host's folders. `boxed`: whether it is in the box, and not in the VM.
    pub fn of(number: u32, given: bool, boxed: bool) -> Self {
        let count = if boxed { subids::MACHINE } else { IN_THE_VM };
        Self {
            first: count * (number + 1),
            count,
            host_user: boxed && given,
            on_disk: boxed,
        }
    }

    /// The ID outside for one of the machine's.
    pub fn outside(&self, id: u32) -> u32 {
        if self.host_user && id == USER {
            return HOST_USER;
        }
        self.first + id
    }

    /// The ID that a file of the machine's has on the disk.
    pub fn on_disk(&self, id: u32) -> u32 {
        if self.on_disk { self.outside(id) } else { id }
    }

    /// The same for a file that comes from elsewhere, where it may belong to
    /// somebody no machine has.
    pub fn of_a_file(&self, id: u32) -> u32 {
        const NOBODY: u32 = 65_534;
        if self.on_disk && id >= self.count {
            return self.on_disk(NOBODY);
        }
        self.on_disk(id)
    }

    /// Whose a file is that has this ID on the disk among the machine's files, by the ID it
    /// has in the machine. `None`: nobody's there.
    pub fn in_the_machine(&self, id: u32) -> Option<u32> {
        if !self.on_disk {
            return Some(id);
        }
        // Its user's, while it was given a folder.
        if id == HOST_USER {
            return Some(USER);
        }
        id.checked_sub(self.first).filter(|id| *id < self.count)
    }

    /// The ID that a file of another machine's has on the disk as one of this machine's.
    pub fn from_another(&self, other: &Self, id: u32) -> u32 {
        self.of_a_file(other.in_the_machine(id).unwrap_or(u32::MAX))
    }

    /// Whether the kernel can show its files with other IDs than they have.
    pub fn are_translated(&self) -> bool {
        !self.on_disk
    }

    /// For `/proc/PID/uid_map`, written from outside.
    pub fn map(&self) -> String {
        let line = |id: u32, count: u32| format!("{id} {} {count}\n", self.outside(id));
        if !self.host_user {
            return line(0, self.count);
        }
        line(0, USER) + &line(USER, 1) + &line(USER + 1, self.count - USER - 1)
    }

    /// Gives them to the user namespace that the process `pid` has made for itself.
    pub fn give(&self, pid: u32) -> io::Result<()> {
        for map in ["uid_map", "gid_map"] {
            fs::write(format!("/proc/{pid}/{map}"), self.map())?;
        }
        Ok(())
    }

    /// The machine's files in `folder`, where what is made is its root's.
    pub fn files(&self, folder: &Path) -> io::Result<Root> {
        let root = Root::at(folder)?;
        Ok(if self.on_disk {
            root.owned_by(self.on_disk(0))
        } else {
            root
        })
    }

    /// Whose its user's files are, while it is not given a folder and while it is.
    pub fn owners_of_the_users(&self) -> [u32; 2] {
        [self.first + USER, HOST_USER]
    }
}

/// How many machines can have IDs of their own here.
pub fn room(boxed: bool) -> io::Result<u32> {
    if !boxed {
        return Ok(u32::MAX / IN_THE_VM - 1);
    }
    let read = |map: &str| Ok::<_, io::Error>(room_in(&fs::read_to_string(map)?));
    Ok(read("/proc/self/uid_map")?.min(read("/proc/self/gid_map")?))
}

/// The last ID there is here, for a kernel that counts groups with a sign.
pub fn last(boxed: bool) -> io::Result<u32> {
    if !boxed {
        return Ok(i32::MAX as u32);
    }
    Ok(subids::MACHINE * (room(boxed)? + 1) - 1)
}

/// The same from the box's own map.
fn room_in(map: &str) -> u32 {
    let mut lines = map.lines().map(|line| {
        let mut numbers = line.split_whitespace().map(str::parse::<u32>);
        (numbers.next(), numbers.nth(1))
    });
    lines
        .find_map(|line| match line {
            (Some(Ok(subids::MACHINE)), Some(Ok(count))) => Some(count / subids::MACHINE),
            _ => None,
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_shares_an_id() {
        // The box: root, the containers, and each machine.
        let mut taken = std::collections::HashSet::from([HOST_USER]);
        taken.extend(1..=subids::CONTAINERS);
        for number in 0..3 {
            let ids = Ids::of(number, false, true);
            for id in 0..subids::MACHINE {
                assert!(taken.insert(ids.outside(id)), "{id} of {number}");
                assert_eq!(ids.on_disk(id), ids.outside(id));
            }
            assert_eq!(ids.map(), format!("0 {} 65536\n", 65536 * (number + 1)));
        }
    }

    #[test]
    fn the_computers_user_comes_with_a_folder() {
        let ids = Ids::of(0, true, true);
        assert_eq!(ids.map(), "0 65536 1000\n1000 0 1\n1001 66537 64535\n");
        assert_eq!(ids.outside(USER), HOST_USER);
        assert_eq!(ids.on_disk(USER), HOST_USER);
        assert_eq!(ids.outside(USER + 1), 66537);
        assert_eq!(ids.owners_of_the_users(), [66536, 0]);
        // Not the next machine's.
        assert_eq!(ids.of_a_file(70_000), 65536 + 65_534);
    }

    #[test]
    fn in_the_vm_nothing_is_different() {
        for given in [false, true] {
            let ids = Ids::of(2, given, false);
            assert_eq!(ids.map(), "0 3145728 1048576\n");
            assert_eq!(ids.outside(USER), 3_146_728);
            assert_eq!(ids.on_disk(USER), USER);
        }
    }

    #[test]
    fn a_second_machine_has_ids_of_its_own() {
        let (one, two) = (Ids::of(0, true, true), Ids::of(1, false, true));
        for id in [0, 33, USER, USER + 1, 65_535] {
            // Whether the first has a folder or not.
            for of in [one, Ids::of(0, false, true)] {
                assert_eq!(two.from_another(&of, of.on_disk(id)), two.on_disk(id));
            }
        }
        // Neither the second's nor the first's own.
        assert_eq!(two.from_another(&one, 3 * 65_536), two.on_disk(65_534));
        let (one, two) = (Ids::of(0, true, false), Ids::of(1, false, false));
        assert_eq!(two.from_another(&one, USER), USER);
    }

    #[test]
    fn how_many_the_box_has_room_for() {
        let none = "         0       1000          1\n         1     100000      65535\n";
        assert_eq!(room_in(none), 0);
        assert_eq!(
            room_in(&format!("{none}     65536    2097152    4194304\n")),
            64
        );
    }
}
