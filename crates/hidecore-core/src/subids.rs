//! The user IDs that a Linux computer sets aside for a user, in `/etc/subuid` and
//! `/etc/subgid`, and what the box does with them (ADR 0028, ADR 0030).
//!
//! | In the box | On the computer |
//! |---|---|
//! | 0 | the user |
//! | 1 to 65,535 | the first range: Docker's containers |
//! | from 65,536, 65,536 for each machine | the second range |
//!
//! What is on the disk keeps its IDs, so the same lines have to lead to the same
//! ranges for ever: their order counts, and what is added comes last.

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

/// So many IDs from `first` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub first: u32,
    pub count: u32,
}

/// What a file gives one user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Given {
    pub containers: Range,
    /// Whole machines only. `None` where there is not enough for one.
    pub machines: Option<Range>,
}

/// Reads the text of `/etc/subuid` or `/etc/subgid`. `None` without a range for
/// this user, who may stand there by number or by name.
pub fn given(text: &str, user: u32, name: Option<&str>) -> Option<Given> {
    let ranges: Vec<_> = lines(text)
        .filter(|(whose, _)| Some(*whose) == name || whose.parse() == Ok(user))
        .map(|(_, range)| range)
        .collect();
    let enough = ranges.iter().position(|range| range.count >= CONTAINERS);
    let largest = (0..ranges.len()).rev().max_by_key(|at| ranges[*at].count);
    let at = enough.or(largest)?;
    let containers = Range {
        count: ranges[at].count.min(CONTAINERS),
        ..ranges[at]
    };
    let rest = Range {
        first: containers.first + containers.count,
        count: ranges[at].count - containers.count,
    };
    let others = ranges.iter().enumerate();
    let others = others
        .filter(|(other, _)| *other != at)
        .map(|(_, one)| *one);
    let machines = std::iter::once(rest).chain(others);
    let machines = machines.map(|range| Range {
        count: range.count - range.count % MACHINE,
        ..range
    });
    Some(Given {
        containers,
        machines: { machines }.find(|range| range.count > 0),
    })
}

/// The range to ask for, above all that both files give to anybody. `None` if
/// there is no room left.
pub fn wanted(users: &str, groups: &str) -> Option<Range> {
    let taken = lines(users).chain(lines(groups));
    let end = taken.map(|(_, range)| range.first.saturating_add(range.count));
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

/// Whether the user `id` has IDs for machines, by the files in `etc`.
pub fn has_machines(etc: &std::path::Path, id: u32) -> bool {
    let read = |file| std::fs::read_to_string(etc.join(file)).unwrap_or_default();
    let name = name_of(&read("passwd"), id).or_else(|| std::env::var("USER").ok());
    ["subuid", "subgid"].into_iter().all(|file| {
        let given = given(&read(file), id, name.as_deref());
        given.is_some_and(|given| given.machines.is_some())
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

    #[test]
    fn what_is_added_changes_nothing_that_was() {
        let usual = "ana:100000:65536\n";
        let before = given(usual, 1000, Some("ana")).unwrap();
        // One is left of it, which is no machine.
        assert_eq!(before.machines, None);
        let asked = wanted(usual, "rui:2000000:65536\n").unwrap();
        assert_eq!(asked, range(2_097_152, MACHINES * MACHINE));
        let mut text = format!("{usual}ana:{}:{}\n", asked.first, asked.count);
        let after = given(&text, 1000, Some("ana")).unwrap();
        assert_eq!(after.containers, before.containers);
        assert_eq!(after.machines, Some(asked));
        // Not even a larger one.
        text.push_str("ana:100000000:90000000\n");
        assert_eq!(given(&text, 1000, Some("ana")), Some(after));
    }

    #[test]
    fn users_and_groups_count() {
        let etc = tempfile::tempdir().unwrap();
        let write = |file: &str, text| std::fs::write(etc.path().join(file), text).unwrap();
        assert!(!has_machines(etc.path(), 1000));
        write("passwd", "ana:x:1000:1000::/home/ana:/bin/sh\n");
        write("subuid", "ana:100000:65536\nana:2097152:4194304\n");
        write("subgid", "ana:100000:65536\n");
        assert!(!has_machines(etc.path(), 1000));
        write("subgid", "ana:100000:65536\nana:2097152:4194304\n");
        assert!(has_machines(etc.path(), 1000));
        assert!(!has_machines(etc.path(), 1001));
    }

    #[test]
    fn one_large_range_does_for_both() {
        let one = given("1000:1000000:200000\n", 1000, None).unwrap();
        assert_eq!(one.containers, range(1_000_000, CONTAINERS));
        assert_eq!(one.machines, Some(range(1_065_535, 2 * MACHINE)));
    }

    #[test]
    fn a_full_computer_has_none_to_give() {
        assert_eq!(wanted("", "").unwrap().first, LOWEST);
        assert_eq!(wanted("x:4294000000:900000\n", ""), None);
        assert_eq!(wanted("x:4291000000:1\n", ""), None);
    }
}
