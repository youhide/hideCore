//! The user a machine gets (ADR 0023, 4): the lines of `passwd` and its
//! siblings, which every distribution reads alike.

/// The first number that distributions give to a person.
pub const USER: u32 = 1000;

/// The name for the host's user `name`, which may have what Linux tools do
/// not take.
pub fn name_for(name: &str) -> String {
    let fits = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let kept: String = name.chars().filter(|c| fits(*c)).take(32).collect();
    let kept = kept.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    // Distributions have these.
    if kept.is_empty() || kept == "root" {
        return "user".to_owned();
    }
    kept.to_owned()
}

/// The files, before or after.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    pub passwd: String,
    pub group: String,
    pub shadow: String,
}

impl Files {
    /// Adds the user, in the place of whoever has the number or the name.
    /// Without a password, which nobody can type then.
    pub fn with_user(&self, name: &str, home: &str, shell: &str) -> Self {
        let number = USER.to_string();
        let taken: Vec<&str> = self
            .passwd
            .lines()
            .filter(|line| field(line, 2) == Some(&number))
            .filter_map(|line| field(line, 0))
            .chain([name])
            .collect();
        let without = |text: &str, id: Option<usize>| {
            let mut kept = String::new();
            for line in text.lines() {
                let named = field(line, 0).is_some_and(|one| taken.contains(&one));
                let numbered = id.is_some_and(|id| field(line, id) == Some(&number));
                if !named && !numbered && !line.is_empty() {
                    kept.push_str(line);
                    kept.push('\n');
                }
            }
            kept
        };
        Self {
            passwd: without(&self.passwd, Some(2))
                + &format!("{name}:x:{USER}:{USER}:{name}:{home}:{shell}\n"),
            group: without(&self.group, Some(2)) + &format!("{name}:x:{USER}:\n"),
            shadow: without(&self.shadow, None) + &format!("{name}:*:20000:0:99999:7:::\n"),
        }
    }

    /// The homes of those the user takes the place of.
    pub fn homes_in_the_way(&self) -> Vec<String> {
        let number = USER.to_string();
        self.passwd
            .lines()
            .filter(|line| field(line, 2) == Some(&number))
            .filter_map(|line| field(line, 5))
            .filter(|home| home.starts_with("/home/"))
            .map(str::to_owned)
            .collect()
    }
}

/// The machine's user, or its root, as its `passwd` has it now.
#[derive(Debug, PartialEq, Eq)]
pub struct User<'a> {
    pub id: u32,
    pub group: u32,
    pub name: &'a str,
    pub home: &'a str,
    pub shell: &'a str,
}

pub fn user_in(passwd: &str, id: u32) -> Option<User<'_>> {
    let number = id.to_string();
    let line = passwd
        .lines()
        .find(|line| field(line, 2) == Some(&number))?;
    let shell = field(line, 6).filter(|shell| !shell.is_empty());
    Some(User {
        id,
        group: field(line, 3)?.parse().ok()?,
        name: field(line, 0)?,
        home: field(line, 5)?,
        shell: shell.unwrap_or("/bin/sh"),
    })
}

/// The groups that the user is in: its own, and those that `group` has it in.
pub fn groups_of(user: &User<'_>, group: &str) -> Vec<u32> {
    let member = |line: &&str| {
        field(line, 3).is_some_and(|members| members.split(',').any(|one| one.trim() == user.name))
    };
    let mut groups: Vec<u32> = group
        .lines()
        .filter(member)
        .filter_map(|line| field(line, 2)?.parse().ok())
        // A machine has no others.
        .filter(|group| *group < 65536)
        .chain([user.group])
        .collect();
    groups.sort_unstable();
    groups.dedup();
    groups
}

fn field(line: &str, index: usize) -> Option<&str> {
    line.split(':').nth(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_s_own_user_makes_room() {
        let before = Files {
            passwd: "root:x:0:0:root:/root:/bin/bash\n\
                     ubuntu:x:1000:1000:Ubuntu:/home/ubuntu:/bin/bash\n"
                .into(),
            group: "root:x:0:\nsudo:x:27:ubuntu\nubuntu:x:1000:\n".into(),
            shadow: "root:*:1:0:99999:7:::\nubuntu:!:1:0:99999:7:::\n".into(),
        };
        assert_eq!(before.homes_in_the_way(), ["/home/ubuntu"]);
        let after = before.with_user("ana", "/home/ana", "/bin/bash");
        assert_eq!(
            after.passwd,
            "root:x:0:0:root:/root:/bin/bash\nana:x:1000:1000:ana:/home/ana:/bin/bash\n"
        );
        assert_eq!(after.group, "root:x:0:\nsudo:x:27:ubuntu\nana:x:1000:\n");
        assert!(!after.shadow.contains("ubuntu") && after.shadow.contains("ana:*:"));
        // Once more changes nothing.
        assert_eq!(after.with_user("ana", "/home/ana", "/bin/bash"), after);
        let user = User {
            id: 1000,
            group: 1000,
            name: "ana",
            home: "/home/ana",
            shell: "/bin/bash",
        };
        assert_eq!(user_in(&after.passwd, USER), Some(user));
        assert_eq!(user_in("root:x:0:0::/root:/bin/sh", USER), None);
        assert_eq!(user_in(&after.passwd, 0).unwrap().home, "/root");
    }

    #[test]
    fn the_groups_of_a_user() {
        let passwd = "ana:x:1000:100::/home/ana:\n";
        let user = user_in(passwd, USER).unwrap();
        assert_eq!((user.group, user.shell), (100, "/bin/sh"));
        let group = "root:x:0:\nusers:x:100:ana\nwheel:x:10:root,ana\naudio:x:63:anabel\n\
                     video:x:39:ana\nfar:x:70000:ana\nbroken\nempty:x:7:\n";
        assert_eq!(groups_of(&user, group), [10, 39, 100]);
    }

    #[test]
    fn names_that_linux_takes() {
        for (host, machine) in [
            ("youri", "youri"),
            ("Ana.Lima", "Ana.Lima"),
            ("josé silva", "jossilva"),
            ("-x:0", "x0"),
            ("0day", "day"),
            ("root", "user"),
            ("", "user"),
        ] {
            assert_eq!(name_for(host), machine);
        }
    }
}
