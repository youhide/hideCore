//! The user IDs that a Linux computer sets aside for a user, in `/etc/subuid` and
//! `/etc/subgid`, and what the box does with them (ADR 0028, ADR 0031).
//!
//! | In the box | On the computer |
//! |---|---|
//! | 0 | the user |
//! | 1 to 65,535 | the largest range: Docker's containers |
//! | from 65,536, 65,536 for each machine | another range, or the rest of that one |
//!
//! What is on the disk keeps its IDs, so the ranges must stay the same whatever
//! else comes into those files. Which ones they are is written down beside the data
//! at the first start, and holds from then on.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::data;

/// How many IDs a machine has: what a distribution expects.
pub const MACHINE: u32 = 1 << 16;

/// How many the containers have, besides root's.
pub const CONTAINERS: u32 = MACHINE - 1;

/// How many machines the range has room for that hideCore asks for.
pub const MACHINES: u32 = 64;

/// What is said where a machine cannot have IDs of its own.
pub const MISSING: &str = "hideCore has no user IDs for machines yet: \
                           `hidecore machine allow` sees to it, once";

/// Below this nothing is asked for: distributions give their first ranges there.
const LOWEST: u32 = 1 << 20;

/// In the data folder: which ranges its files belong to.
const NOTE: &str = "ids.json";

/// So many IDs from `first` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub first: u32,
    pub count: u32,
}

impl Range {
    /// The first ID after it.
    fn end(self) -> u32 {
        self.first.saturating_add(self.count)
    }

    fn overlaps(self, other: Self) -> bool {
        self.first < other.end() && other.first < self.end()
    }
}

/// What a file gives one user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Given {
    pub containers: Range,
    /// Whole machines only. `None` where there is not enough for one.
    pub machines: Option<Range>,
}

/// What a box has, of users and of groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Both {
    pub users: Given,
    pub groups: Given,
}

/// Chooses from the text of `/etc/subuid` or `/etc/subgid`. `None` without a range
/// for this user, who may stand there by number or by name. The containers have the
/// largest, and the last of those that are as large: so hideCore 0.1 chose, which
/// wrote nothing down.
pub fn given(text: &str, user: u32, name: Option<&str>) -> Option<Given> {
    let ranges = ranges(text, user, name);
    let largest = ranges.iter().max_by_key(|range| range.count)?;
    let containers = Range {
        count: largest.count.min(CONTAINERS),
        ..*largest
    };
    Some(Given {
        containers,
        machines: for_machines(&ranges, containers),
    })
}

fn ranges(text: &str, user: u32, name: Option<&str>) -> Vec<Range> {
    lines(text)
        .filter(|(whose, _)| Some(*whose) == name || whose.parse() == Ok(user))
        .map(|(_, range)| range)
        .collect()
}

/// The largest that is left beside the containers', in whole machines.
fn for_machines(ranges: &[Range], containers: Range) -> Option<Range> {
    let left = ranges.iter().filter_map(|range| {
        let first = containers.end();
        if (range.first..range.end()).contains(&first) {
            let count = range.end() - first;
            return Some(Range { first, count });
        }
        (!range.overlaps(containers)).then_some(*range)
    });
    left.map(whole)
        .filter(|range| range.count > 0)
        .max_by_key(|range| range.count)
}

fn whole(range: Range) -> Range {
    let count = range.count - range.count % MACHINE;
    Range { count, ..range }
}

/// The same as `noted`, if the text still gives it all to this user. A range that
/// was made longer since is used as far as it goes; one there was none of is chosen.
/// Fails with all that is not given any more.
fn still(
    text: &str,
    user: u32,
    name: Option<&str>,
    noted: Given,
) -> std::result::Result<Given, Vec<Range>> {
    let ranges = ranges(text, user, name);
    // Up to `beside`, which is in use already.
    let kept = |noted: Range, beside: Option<Range>| {
        let mut end = noted.first;
        // One line may go on where another ends.
        while let Some(range) = ranges
            .iter()
            .find(|range| (range.first..range.end()).contains(&end))
        {
            end = range.end();
        }
        if end < noted.end() {
            return None;
        }
        if let Some(beside) = beside.filter(|beside| beside.first >= noted.end()) {
            end = end.min(beside.first);
        }
        let count = end - noted.first;
        Some(Range { count, ..noted })
    };
    let containers = kept(noted.containers, noted.machines);
    let machines = noted
        .machines
        .map(|machines| kept(machines, Some(noted.containers)));
    let (Some(mut containers), None | Some(Some(_))) = (containers, machines) else {
        let mut gone = Vec::new();
        gone.extend(containers.is_none().then_some(noted.containers));
        gone.extend(noted.machines.filter(|_| machines == Some(None)));
        return Err(gone);
    };
    containers.count = containers.count.min(CONTAINERS);
    Ok(Given {
        containers,
        machines: match machines {
            Some(machines) => machines.map(whole),
            None => for_machines(&ranges, containers),
        },
    })
}

/// Which IDs the box of the user `id` has, by the files in `etc` and by what is
/// written down in the data folder. Never others than those: the files there would
/// be nobody's. The error is [`io::ErrorKind::NotFound`] where nothing is set aside.
pub fn of(etc: &Path, id: u32, folder: Option<&Path>) -> io::Result<Both> {
    let noted = folder.map_or(Ok(None), noted)?;
    // Whom /etc/passwd does not have, such as a user of a company's directory, the
    // session names.
    let read = |file: &str| std::fs::read_to_string(etc.join(file)).unwrap_or_default();
    let name = name_of(&read("passwd"), id).or_else(|| std::env::var("USER").ok());
    let name = name.as_deref();
    let shown = name.unwrap_or("USER");
    let (users, groups) = (read("subuid"), read("subgid"));
    let Some(mut noted) = noted else {
        let one = |file, text| {
            given(text, id, name).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "{} sets no IDs aside for you: \
                         sudo usermod --add-subuids 100000-165535 --add-subgids 100000-165535 \
                         {shown}",
                        etc.join(file).display()
                    ),
                )
            })
        };
        return Ok(Both {
            users: one("subuid", &users)?,
            groups: one("subgid", &groups)?,
        });
    };
    if !folder.is_some_and(has_a_machine) {
        // No file has those yet.
        (noted.users.machines, noted.groups.machines) = (None, None);
    }
    match (
        still(&users, id, name, noted.users),
        still(&groups, id, name, noted.groups),
    ) {
        (Ok(users), Ok(groups)) => Ok(Both { users, groups }),
        (users, groups) => {
            let gone = [("--add-subuids", users), ("--add-subgids", groups)];
            let mut options = String::new();
            for (option, ranges) in gone {
                for range in ranges.err().unwrap_or_default() {
                    let (first, last) = (range.first, range.end() - 1);
                    options.push_str(&format!("{option} {first}-{last} "));
                }
            }
            Err(io::Error::other(format!(
                "/etc/subuid and /etc/subgid do not give you all the IDs any more that the files \
                 of your containers and machines belong to. With others hideCore could not read \
                 them, so it does not start. This gives them back: sudo usermod {options}{shown}"
            )))
        }
    }
}

/// Whether there may be files that belong to a machine's IDs.
fn has_a_machine(folder: &Path) -> bool {
    match std::fs::read_dir(folder.join("data/machines")) {
        Ok(mut machines) => machines.next().is_some(),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// The same, and writes it down in the data folder.
pub fn keep(etc: &Path, id: u32, folder: &Path) -> io::Result<Both> {
    let both = of(etc, id, Some(folder))?;
    if noted(folder)? != Some(both) {
        // In one step, and on the disk before anything is made with it.
        let partial = folder.join("ids.json.partial");
        let mut file = std::fs::File::create(&partial)?;
        io::Write::write_all(&mut file, &serde_json::to_vec(&both)?)?;
        file.sync_all()?;
        std::fs::rename(partial, folder.join(NOTE))?;
    }
    // hideCore 0.1 does not read the note.
    let first = |both: Both| [both.users, both.groups].map(|given| given.containers.first);
    if of(etc, id, None).map(first).ok() != Some(first(both)) {
        data::not_before(data::OWN_IDS, folder)?;
    }
    Ok(both)
}

fn noted(folder: &Path) -> io::Result<Option<Both>> {
    let file = folder.join(NOTE);
    match std::fs::read(&file) {
        Ok(text) => serde_json::from_slice(&text)
            .map(Some)
            .map_err(|error| io::Error::other(format!("{} is not right: {error}", file.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether the user `id` has IDs for machines.
pub fn has_machines(etc: &Path, id: u32, folder: &Path) -> bool {
    of(etc, id, Some(folder))
        .is_ok_and(|both| both.users.machines.is_some() && both.groups.machines.is_some())
}

/// The range to ask for, above all that both files give to anybody. `None` if
/// there is no room left.
pub fn wanted(users: &str, groups: &str) -> Option<Range> {
    let taken = lines(users).chain(lines(groups));
    let end = taken.map(|(_, range)| range.end());
    let first = end
        .max()
        .unwrap_or(0)
        .max(LOWEST)
        .checked_next_multiple_of(MACHINE)?;
    let count = MACHINES * MACHINE;
    // The last ID means none.
    (first.checked_add(count)? < u32::MAX).then_some(Range { first, count })
}

fn lines(text: &str) -> impl Iterator<Item = (&str, Range)> {
    text.lines().filter_map(|line| {
        let mut fields = line.trim().split(':');
        let whose = fields.next()?;
        let (first, count) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
        (count > 0).then_some((whose, Range { first, count }))
    })
}

/// The name of the user `id` in the text of `/etc/passwd`.
pub fn name_of(passwd: &str, id: u32) -> Option<String> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        (fields.nth(1)?.parse() == Ok(id)).then(|| name.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(first: u32, count: u32) -> Range {
        Range { first, count }
    }

    #[test]
    fn whose_ids_they_are() {
        let passwd = "root:x:0:0::/root:/bin/sh\nana:x:1000:1000:Ana:/home/ana:/bin/bash\n";
        assert_eq!(name_of(passwd, 1000).as_deref(), Some("ana"));
        assert_eq!(name_of(passwd, 1001), None);
        let text = "rui:100000:65536\nana:165536:10\n1000:300000:65536\nana:1:0\nana:x\n";
        let containers = |user, name| Some(given(text, user, name)?.containers);
        assert_eq!(
            containers(1000, Some("ana")),
            Some(range(300_000, CONTAINERS))
        );
        assert_eq!(containers(7, Some("ana")), Some(range(165_536, 10)));
        assert_eq!(containers(7, None), None);
    }

    /// `/etc` with the same in both files, and a data folder.
    struct Computer(tempfile::TempDir);

    impl Computer {
        fn new(ranges: &str) -> Self {
            let computer = Self(tempfile::tempdir().unwrap());
            std::fs::create_dir(computer.folder()).unwrap();
            computer.write("passwd", "ana:x:1000:1000::/home/ana:/bin/sh\n");
            computer.set(ranges);
            computer
        }

        fn folder(&self) -> std::path::PathBuf {
            self.0.path().join("data")
        }

        fn write(&self, file: &str, text: &str) {
            std::fs::write(self.0.path().join(file), text).unwrap();
        }

        fn set(&self, ranges: &str) {
            self.write("subuid", ranges);
            self.write("subgid", ranges);
        }

        fn keep(&self) -> io::Result<Both> {
            keep(self.0.path(), 1000, &self.folder())
        }

        fn containers(&self) -> u32 {
            let both = self.keep().unwrap();
            assert_eq!(both.users, both.groups);
            both.users.containers.first
        }

        fn make_a_machine(&self) {
            std::fs::create_dir_all(self.folder().join("data/machines/lab")).unwrap();
        }

        fn has_machines(&self) -> bool {
            has_machines(self.0.path(), 1000, &self.folder())
        }
    }

    /// What hideCore 0.1.2 had for this, as it was.
    fn chosen_by_0_1(given: &str, user: u32, name: Option<&str>) -> Option<(u32, u32)> {
        let ranges = given.lines().filter_map(|line| {
            let mut fields = line.trim().split(':');
            let whose = fields.next()?;
            let mine = Some(whose) == name || whose.parse() == Ok(user);
            let (first, count) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
            (mine && count > 0).then_some((first, count))
        });
        ranges.max_by_key(|(_, count): &(u32, u32)| *count)
    }

    #[test]
    fn an_update_keeps_the_containers_ids() {
        for ranges in [
            "ana:100000:65536\n",
            "ana:100000:65536\nana:300000:131072\n",
            "ana:300000:131072\nana:100000:65536\n",
            "ana:100000:65536\nana:300000:65536\n",
            "ana:100000:65536\n1000:300000:65536\nrui:500000:900000\n",
            "ana:100000:65536\nana:100000:65536\n",
            "ana:100000:1000\nana:300000:2000\n",
        ] {
            let (first, _) = chosen_by_0_1(ranges, 1000, Some("ana")).unwrap();
            assert_eq!(Computer::new(ranges).containers(), first, "{ranges}");
        }
    }

    #[test]
    fn the_order_and_what_is_added_change_nothing() {
        let computer = Computer::new("ana:100000:65536\nana:300000:65536\n");
        let before = computer.keep().unwrap();
        computer.make_a_machine();
        assert_eq!(before.users.containers, range(300_000, CONTAINERS));
        assert_eq!(before.users.machines, Some(range(100_000, MACHINE)));
        computer.set("ana:300000:65536\nana:100000:65536\n");
        assert_eq!(computer.keep().unwrap(), before);
        // Not even a larger one.
        computer.set("ana:900000:9000000\nana:300000:65536\nana:100000:65536\n");
        assert_eq!(computer.keep().unwrap(), before);
        // Two lines that became one.
        computer.set("ana:100000:300000\n");
        let after = computer.keep().unwrap().users;
        assert_eq!(after.containers, before.users.containers);
        assert_eq!(after.machines, Some(range(100_000, 3 * MACHINE)));
    }

    #[test]
    fn what_machines_are_given_is_for_them() {
        let usual = "ana:100000:65536\n";
        let computer = Computer::new(usual);
        // One is left of it, which is no machine.
        assert_eq!(computer.keep().unwrap().users.machines, None);
        assert!(!computer.has_machines());
        crate::data::claim(&computer.folder()).unwrap();
        let mark = || std::fs::read_to_string(computer.folder().join("data.json")).unwrap();
        assert!(mark().contains("\"format\":1"), "{}", mark());

        let asked = wanted(usual, "rui:2000000:65536\n").unwrap();
        assert_eq!(asked, range(2_097_152, MACHINES * MACHINE));
        let both = format!("{usual}ana:{}:{}\n", asked.first, asked.count);
        computer.write("subuid", &both);
        assert!(!computer.has_machines());
        computer.write("subgid", &both);
        assert!(computer.has_machines());
        let after = computer.keep().unwrap();
        assert_eq!(after.users.containers, range(100_000, CONTAINERS));
        assert_eq!(after.users.machines, Some(asked));
        // hideCore 0.1 would take the larger one for the containers.
        assert!(mark().contains("\"format\":2"), "{}", mark());
    }

    #[test]
    fn a_range_that_went_away_is_asked_for() {
        let both = "ana:100000:65536\nana:2097152:4194304\n";
        let computer = Computer::new("ana:100000:65536\n");
        computer.keep().unwrap();
        computer.set(both);
        computer.keep().unwrap();
        computer.make_a_machine();
        let (containers, machines) = ("100000-165534", "2097152-6291455");
        for (left, gone) in [
            ("ana:100000:65536\n", vec![machines]),
            ("ana:2097152:4194304\n", vec![containers]),
            ("ana:100000:65000\nana:2097152:4194304\n", vec![containers]),
            ("rui:100000:65536\n", vec![containers, machines]),
        ] {
            computer.write("subgid", left);
            let error = computer.keep().unwrap_err();
            let gone: String = gone
                .iter()
                .map(|range| format!("--add-subgids {range} "))
                .collect();
            let command = format!("sudo usermod {gone}ana");
            assert!(error.to_string().ends_with(&command), "{error}");
            assert!(!computer.has_machines());
        }
        computer.write("subgid", both);
        computer.keep().unwrap();
        // Not taken for a new one.
        std::fs::write(computer.folder().join(NOTE), "{").unwrap();
        assert!(computer.keep().is_err());
    }

    #[test]
    fn a_range_that_no_machine_has_yet_may_change() {
        let computer = Computer::new("ana:100000:65536\nana:300000:65536\n");
        assert_eq!(
            computer.keep().unwrap().users.machines,
            Some(range(100_000, MACHINE))
        );
        // The larger one that was asked for is taken.
        computer.set("ana:100000:65536\nana:300000:65536\nana:2097152:4194304\n");
        let machines = computer.keep().unwrap().users.machines;
        assert_eq!(machines, Some(range(2_097_152, MACHINES * MACHINE)));
        computer.set("ana:300000:65536\n");
        let both = computer.keep().unwrap().users;
        assert_eq!(both.containers, range(300_000, CONTAINERS));
        assert_eq!(both.machines, None);
    }

    #[test]
    fn nothing_set_aside_is_an_error_of_its_own() {
        let error = Computer::new("rui:100000:65536\n").keep().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_range_that_grew_is_used_and_nothing_twice() {
        let computer = Computer::new("ana:100000:1000\nana:200000:1000\n");
        let before = computer.keep().unwrap().users;
        assert_eq!(before.containers, range(200_000, 1000));
        computer.set("ana:200000:65536\n");
        let after = computer.keep().unwrap().users;
        assert_eq!(after.containers, range(200_000, CONTAINERS));
        // The machines' begins right behind it, and has two in one line with it.
        computer.set("ana:200000:200000\n");
        let after = computer.keep().unwrap().users;
        assert_eq!(after.machines, Some(range(265_535, 2 * MACHINE)));
        assert_eq!(computer.keep().unwrap().users, after);
    }

    #[test]
    fn a_full_computer_has_none_to_give() {
        assert_eq!(wanted("", "").unwrap().first, LOWEST);
        assert_eq!(wanted("x:4294000000:900000\n", ""), None);
        assert_eq!(wanted("x:4291000000:1\n", ""), None);
    }
}
