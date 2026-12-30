//! Changes `config.toml` key by key, and leaves the rest of the file as the
//! user wrote it: comments, order and spacing. The daemon reads the file when
//! it starts.

use std::fs::File;
use std::io;
use std::ops::{Range, RangeInclusive};
use std::path::Path;
use std::time::Duration;

use hidecore_core::config::{
    Appearance, ByteSize, Config, ConfigError, FreezePolicy, VmConfig, Wrong,
};
use hidecore_core::paths::Paths;
use hidecore_platform::files::new_private_file;
use toml_edit::{Array, Document, DocumentMut, Item, Table, TableLike, Value};

/// How a file that was not there begins.
pub const TEMPLATE: &str = "# hideCore's configuration. Every setting has a default, so this file\n\
                            # holds only what you change. The settings are in\n\
                            # https://hidecore.app/guide/settings.html\n";

/// A setting and its new value: `None` for the default, which the file then
/// does not mention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Cpus(Option<u32>),
    Memory(Option<ByteSize>),
    Disk(Option<ByteSize>),
    Rosetta(Option<bool>),
    Domains(Option<bool>),
    /// Whether the engine trusts the certificates that were added to this computer.
    Certificates(Option<bool>),
    DesktopWindows(Option<bool>),
    DesktopWithoutLimits(Option<bool>),
    Updates(Option<bool>),
    /// One of the settings of `[notifications]`, by its name there.
    Notifications(&'static str, Option<bool>),
    Freeze(Option<FreezePolicy>),
    After(Option<Duration>),
    Shares(Option<Vec<String>>),
    /// The folders that Linux machines see, each writable or with `:ro`.
    MachineShares(Option<Vec<String>>),
    /// Whether they go to sleep when nobody uses them.
    MachineSleep(Option<bool>),
    Kubernetes(Option<bool>),
    /// Whether this computer builds for the user's others.
    BuildsForOthers(Option<bool>),
    /// Whether its builds go to them.
    BuildsOnOthers(Option<bool>),
    /// Whether what is plugged in can go to Linux.
    Usb(Option<bool>),
    /// What does, by its ID.
    UsbGiven(Option<Vec<String>>),
    Terminal(Option<String>),
    Theme(Option<Appearance>),
    /// Whether hideCore starts when the user logs in.
    Login(Option<bool>),
    MenuBar(Option<bool>),
    /// A project's folders on the VM's disk; `None` takes the project out.
    Hybrid(String, Option<Vec<String>>),
}

/// What a key is to hold.
enum New {
    Value(Value),
    /// A list, whose entries that stay keep their comments.
    List(Vec<String>),
    Default,
}

impl Change {
    /// The path to the key, and what goes there.
    fn place(&self) -> (Vec<&str>, New) {
        let value = |value: Option<Value>| value.map_or(New::Default, New::Value);
        let list = |list: &Option<Vec<String>>| list.clone().map_or(New::Default, New::List);
        match self {
            Self::Cpus(cpus) => (
                vec!["vm", "cpus"],
                value(cpus.map(|cpus| i64::from(cpus).into())),
            ),
            Self::Memory(size) => (
                vec!["vm", "memory"],
                value(size.map(|size| size.to_string().into())),
            ),
            Self::Disk(size) => (
                vec!["vm", "disk"],
                value(size.map(|size| size.to_string().into())),
            ),
            Self::Rosetta(on) => (vec!["vm", "rosetta"], value(on.map(Value::from))),
            Self::Domains(on) => (vec!["domains", "enabled"], value(on.map(Value::from))),
            Self::Certificates(on) => (
                vec!["certificates", "from_computer"],
                value(on.map(Value::from)),
            ),
            Self::DesktopWindows(on) => (vec!["desktop", "windows"], value(on.map(Value::from))),
            Self::DesktopWithoutLimits(on) => (
                vec!["desktop", "without_limits"],
                value(on.map(Value::from)),
            ),
            Self::Updates(on) => (vec!["updates", "check"], value(on.map(Value::from))),
            Self::Notifications(which, on) => {
                (vec!["notifications", which], value(on.map(Value::from)))
            }
            Self::Freeze(policy) => (
                vec!["idle", "freeze"],
                value(policy.map(|policy| {
                    match policy {
                        FreezePolicy::NoContainers => "no-containers",
                        FreezePolicy::NoTraffic => "no-traffic",
                        FreezePolicy::Never => "never",
                    }
                    .into()
                })),
            ),
            Self::After(after) => (
                vec!["idle", "after"],
                value(after.map(|after| duration(after).into())),
            ),
            Self::Shares(paths) => (vec!["shares", "paths"], list(paths)),
            Self::MachineShares(paths) => (vec!["machines", "shares"], list(paths)),
            Self::MachineSleep(on) => (vec!["machines", "sleep"], value(on.map(Value::from))),
            Self::Kubernetes(on) => (vec!["kubernetes", "enabled"], value(on.map(Value::from))),
            Self::BuildsForOthers(on) => (vec!["builds", "for_others"], value(on.map(Value::from))),
            Self::BuildsOnOthers(on) => (vec!["builds", "on_others"], value(on.map(Value::from))),
            Self::Usb(on) => (vec!["usb", "enabled"], value(on.map(Value::from))),
            Self::UsbGiven(ids) => (vec!["usb", "given"], list(ids)),
            Self::Terminal(name) => (
                vec!["app", "terminal"],
                value(name.clone().map(Value::from)),
            ),
            Self::Theme(theme) => (
                vec!["app", "theme"],
                value(theme.map(|theme| {
                    match theme {
                        Appearance::System => "system",
                        Appearance::Dark => "dark",
                        Appearance::Light => "light",
                    }
                    .into()
                })),
            ),
            Self::Login(on) => (vec!["app", "login"], value(on.map(Value::from))),
            Self::MenuBar(on) => (vec!["app", "menu_bar"], value(on.map(Value::from))),
            Self::Hybrid(project, folders) => (vec!["hybrid", "projects", project], list(folders)),
        }
    }

    /// What the list to change holds in `config`, written in the file or not.
    fn list_now(&self, config: &Config) -> Vec<String> {
        match self {
            Self::Shares(_) => config.shares.paths.clone(),
            Self::MachineShares(_) => config.machines.shares.clone(),
            Self::UsbGiven(_) => config.usb.given.clone(),
            Self::Hybrid(project, _) => {
                let projects = &config.hybrid.projects;
                projects.get(project).cloned().unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }
}

/// `5m`, in the largest unit that keeps it whole.
pub fn duration(duration: Duration) -> String {
    match duration.as_secs() {
        seconds if seconds > 0 && seconds.is_multiple_of(3600) => format!("{}h", seconds / 3600),
        seconds if seconds > 0 && seconds.is_multiple_of(60) => format!("{}m", seconds / 60),
        seconds => format!("{seconds}s"),
    }
}

/// Reads the file; the defaults where there is none. The error says where the
/// file is wrong.
pub fn read(paths: &Paths) -> Result<Config, String> {
    Config::load(paths).map_err(|error| error.to_string())
}

/// Reads the file as the daemon does when it starts, with its text: what is wrong here would
/// keep it from starting. For whoever is about to stop one that runs.
pub fn check(paths: &Paths) -> io::Result<(Config, String)> {
    let (config, text) = Config::load_with_text(paths).map_err(io::Error::other)?;
    #[cfg(target_os = "macos")]
    fits(
        &paths.config_file,
        &text,
        &config.vm,
        &hidecore_platform::macos::limits(),
    )
    .map_err(|wrong| io::Error::other(ConfigError::Wrong(wrong)))?;
    Ok((config, text))
}

/// What is wrong in the file, if that is what [`check`] says.
pub fn wrong(error: &io::Error) -> Option<&Wrong> {
    match error.get_ref()?.downcast_ref()? {
        ConfigError::Wrong(wrong) => Some(wrong),
        ConfigError::Read { .. } => None,
    }
}

/// Whether this Mac lets a VM have what the file asks for. Says it in the user's words,
/// which the framework would not.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "only a Mac has the VM")
)]
fn fits(
    file: &Path,
    text: &str,
    vm: &VmConfig,
    (some_cpus, some_memory): &(RangeInclusive<usize>, RangeInclusive<u64>),
) -> Result<(), Wrong> {
    // The key's name is in no other group, and a line is all that is said.
    let wrong = |key: &str, problem: &str| {
        let mut at = 0;
        let line = text.split_inclusive('\n').find_map(|line| {
            let begin = at;
            at += line.len();
            line.trim_start().starts_with(key).then_some(begin)
        });
        Wrong::new(file, text, line, problem)
    };
    if let Some(cpus) = vm.cpus
        && !some_cpus.contains(&(cpus as usize))
    {
        let (least, most) = some_cpus.clone().into_inner();
        let problem = format!("this Mac lets a VM have {least} to {most} processors");
        return Err(wrong("cpus", &problem));
    }
    if let Some(memory) = vm.memory
        && !some_memory.contains(&whole_mib(memory.0))
    {
        let (least, most) = some_memory.clone().into_inner();
        let (least, most) = (least >> 20, most >> 20);
        let problem = format!("this Mac lets a VM have {least} to {most} MiB of memory");
        return Err(wrong("memory", &problem));
    }
    Ok(())
}

/// Virtualization.framework wants a multiple of 1 MiB.
pub fn whole_mib(bytes: u64) -> u64 {
    bytes >> 20 << 20
}

/// Makes a change in the file, and gives what it holds then. Nothing is
/// written if the file is wrong already, or would be.
pub fn change(paths: &Paths, change: &Change) -> Result<Config, String> {
    let file = &paths.config_file;
    let problem = |what: &str, error: io::Error| format!("{what} {}: {error}", file.display());
    let text = Config::text(file).map_err(|error| error.to_string())?;
    let text = text.unwrap_or_else(|| TEMPLATE.to_owned());
    let wrong = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let before = Config::parse_file(paths, &text).map_err(|error| error.to_string())?;
    let text = edit(&text, change, &before).map_err(|error| wrong(&error))?;
    // The file is right, so what is wrong is the new value.
    let config = Config::parse_for(paths, &text).map_err(|error| error.message().to_owned())?;
    // One that holds nothing but how hideCore begins it is as good as none, and Kubernetes
    // that was only tried leaves none. A link is the user's.
    let is_nothing = text.trim_end() == TEMPLATE.trim_end() && !file.is_symlink();
    let written = match is_nothing {
        true => match std::fs::remove_file(file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
        false => save(file, &text),
    };
    written.map_err(|error| problem("writing", error))?;
    Ok(config)
}

/// Makes sure there is a file to open in an editor.
pub fn make(file: &Path) -> io::Result<()> {
    match file.try_exists()? {
        true => Ok(()),
        false => save(file, TEMPLATE),
    }
}

/// Replaces the file in one step, so nobody reads half of it. A link, as in
/// many dotfiles, stays one: what it points to is written.
pub fn save(file: &Path, text: &str) -> io::Result<()> {
    let file = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut temporary = file.clone().into_os_string();
    temporary.push(".saving");
    let temporary = std::path::PathBuf::from(temporary);
    let _ = std::fs::remove_file(&temporary);
    // Docker's configuration may hold passwords: never readable by others,
    // unless it already was.
    let new = new_private_file(&temporary)?;
    replace(&file, new, &temporary, text).inspect_err(|_| {
        // It has what the file has, passwords too. What went wrong first is what is told.
        let _ = std::fs::remove_file(&temporary);
    })
}

fn replace(file: &Path, mut new: File, temporary: &Path, text: &str) -> io::Result<()> {
    std::io::Write::write_all(&mut new, text.as_bytes())?;
    // Windows neither renames nor removes a file that is open.
    drop(new);
    if let Ok(old) = file.metadata() {
        std::fs::set_permissions(temporary, old.permissions())?;
    }
    std::fs::rename(temporary, file)
}

fn edit(text: &str, change: &Change, before: &Config) -> Result<String, toml_edit::TomlError> {
    let (path, new) = change.place();
    let (key, tables) = path.split_last().expect("every key has a name");
    if matches!(new, New::Default)
        && let Some(lines) = own_lines(text, &path)?
    {
        return Ok(without_empty(&text[..lines.start], &text[lines.end..]));
    }
    let mut document: DocumentMut = text.parse()?;
    // A new section goes to the end, below whatever comments are there.
    if !matches!(new, New::Default) && !document.contains_key(tables[0]) && !text.trim().is_empty()
    {
        let section = edit("", change, before)?;
        return Ok(format!("{}\n\n{section}", text.trim_end()));
    }
    match new {
        New::Default => {
            if let Some(table) = existing(document.as_table_mut(), tables) {
                table.remove(key);
            }
        }
        New::Value(mut value) => {
            let table = made(document.as_table_mut(), tables, false);
            match table.get_mut(key) {
                // The comment after the old value stays.
                Some(Item::Value(old)) => {
                    *value.decor_mut() = old.decor().clone();
                    *old = value;
                }
                _ => {
                    table.insert(key, Item::Value(value));
                }
            }
        }
        New::List(wanted) => {
            let table = made(document.as_table_mut(), tables, false);
            if !table.get(key).is_some_and(Item::is_array) {
                let now: Array = change.list_now(before).into_iter().collect();
                table.insert(key, Item::Value(Value::Array(now)));
            }
            let list = table.get_mut(key).and_then(Item::as_array_mut);
            fit(list.expect("just made it one"), &wanted);
        }
    }
    Ok(document.to_string())
}

/// Takes out of `list` what is not `wanted`, and puts what is missing at its
/// end, on a line of its own if the others are.
fn fit(list: &mut Array, wanted: &[String]) {
    let is = |value: &Value, text: &String| value.as_str() == Some(text);
    list.retain(|value| wanted.iter().any(|text| is(value, text)));
    for text in wanted {
        if list.iter().any(|value| is(value, text)) {
            continue;
        }
        let before = list
            .iter()
            .last()
            .and_then(|last| last.decor().prefix()?.as_str())
            .and_then(|prefix| Some(prefix[prefix.rfind('\n')?..].to_owned()));
        match before {
            Some(before) => list.push_formatted(Value::from(text).decorated(before, "")),
            None => list.push(text),
        }
    }
}

/// The lines a key and its value have for themselves, so that taking the key
/// out leaves the comments above it. `None` when they share a line with
/// something else, or the key is not there.
fn own_lines(text: &str, path: &[&str]) -> Result<Option<Range<usize>>, toml_edit::TomlError> {
    let document = Document::parse(text)?;
    let (key, tables) = path.split_last().expect("every key has a name");
    let mut table: &Table = document.as_table();
    for name in tables {
        let Some(Item::Table(inside)) = table.get(name) else {
            return Ok(None);
        };
        table = inside;
    }
    let Some((key, item)) = table.get_key_value(key) else {
        return Ok(None);
    };
    let (Some(key), Some(value)) = (key.span(), item.span()) else {
        return Ok(None);
    };
    let start = text[..key.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[value.end..]
        .find('\n')
        .map_or(text.len(), |at| value.end + at + 1);
    let after = text[value.end..end].trim();
    let alone = text[start..key.start].trim().is_empty()
        && (after.is_empty() || after.starts_with('#'))
        && !table.is_dotted();
    Ok(alone.then_some(start..end))
}

/// The text without what was between, and without the section that this was in if nothing is
/// left of it. One with a comment, or right below one, stays.
fn without_empty(before: &str, after: &str) -> String {
    let begins = before.trim_end().rfind('\n').map_or(0, |at| at + 1);
    let is_section = |text: &str| text.trim_start().starts_with('[');
    let head = before[begins..].trim();
    let above = before[..begins].lines().next_back().unwrap_or_default();
    let is_empty = is_section(head)
        && !head.contains('#')
        && !above.trim_start().starts_with('#')
        && (after.trim().is_empty() || is_section(after));
    if !is_empty {
        return [before, after].concat();
    }
    let (before, after) = (before[..begins].trim_end(), after.trim_start());
    match (before, after) {
        ("", after) => after.to_owned(),
        (before, "") => format!("{before}\n"),
        (before, after) => format!("{before}\n\n{after}"),
    }
}

/// The table at `path`, if it is there.
fn existing<'a>(table: &'a mut dyn TableLike, path: &[&str]) -> Option<&'a mut dyn TableLike> {
    match path.split_first() {
        None => Some(table),
        Some((first, rest)) => existing(table.get_mut(first)?.as_table_like_mut()?, rest),
    }
}

/// The table at `path`, made where it is missing: `inline`, as `{ … }`, inside
/// one that is.
fn made<'a>(table: &'a mut dyn TableLike, path: &[&str], inline: bool) -> &'a mut dyn TableLike {
    let Some((first, rest)) = path.split_first() else {
        return table;
    };
    if table.get(first).is_none() {
        let new = if inline {
            Item::Value(Value::InlineTable(Default::default()))
        } else {
            let mut new = Table::new();
            // `[hybrid]` alone says nothing: only `[hybrid.projects]` is written.
            new.set_implicit(true);
            Item::Table(new)
        };
        table.insert(first, new);
    }
    let inside = table.get_mut(first).expect("just made");
    let inline = inline || inside.is_inline_table();
    let inside = inside
        .as_table_like_mut()
        .expect("the configuration was read, so this is a table");
    made(inside, rest, inline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edited(text: &str, change: Change) -> String {
        let new = edit(text, &change, &Config::parse(text).unwrap()).unwrap();
        Config::parse(&new).unwrap_or_else(|error| panic!("{error}\n{new}"));
        new
    }

    #[test]
    fn a_vm_this_mac_does_not_allow_is_named() {
        const GIB: u64 = 1 << 30;
        let limits = (1..=12, 128 << 20..=16 * GIB);
        let look = |text: &str| {
            let config = Config::parse(text).unwrap();
            fits(Path::new("/a.toml"), text, &config.vm, &limits).map_err(|wrong| wrong.to_string())
        };
        look("").unwrap();
        look("[vm]\ncpus = 12\nmemory = \"16 GiB\"\n").unwrap();
        assert_eq!(
            look("[vm]\nmemory = \"1 GiB\"\n  cpus = 13\n").unwrap_err(),
            "/a.toml, line 3 (`cpus = 13`): this Mac lets a VM have 1 to 12 processors"
        );
        let much = look("[vm]\nmemory = \"32 GiB\"\n").unwrap_err();
        assert!(
            much.contains("line 2") && much.contains("128 to 16384 MiB"),
            "{much}"
        );
        assert!(look("[vm]\nmemory = 1\n").is_err());
        // Said without the line where that is not found.
        let inline = look("vm = { cpus = 13 }\n").unwrap_err();
        assert!(inline.starts_with("/a.toml: this Mac"), "{inline}");
    }

    const MINE: &str = "\
# Mine
[vm]
# This Mac has eight.
cpus = 4 # half
memory = \"8 GiB\"

[shares]
paths = [
    \"~\", # everything of mine
    # The other disk.
    \"/Volumes/Work\",
]
";

    #[test]
    fn a_change_leaves_the_rest_as_it_was() {
        assert_eq!(
            edited(MINE, Change::Cpus(Some(6))),
            MINE.replace("cpus = 4", "cpus = 6")
        );
        assert_eq!(
            edited(MINE, Change::Memory(Some(ByteSize::gib(12)))),
            MINE.replace("8 GiB", "12 GiB")
        );
        let more = edited(MINE, Change::Disk(Some(ByteSize::gib(64))));
        assert_eq!(
            more,
            MINE.replace("8 GiB\"\n", "8 GiB\"\ndisk = \"64 GiB\"\n")
        );
    }

    #[test]
    fn the_default_is_not_written() {
        assert_eq!(
            edited(MINE, Change::Cpus(None)),
            MINE.replace("cpus = 4 # half\n", ""),
            "the comment above may be about more than this key"
        );
        assert_eq!(edited(MINE, Change::Rosetta(None)), MINE);
        assert_eq!(
            edited(MINE, Change::Shares(None)),
            MINE[..MINE.find("\n[shares]").unwrap()]
        );
        // A section goes with the last that it had, unless the user has said something there.
        let alone = "[app]\ntheme = \"dark\"\n\n[vm]\ncpus = 4\n\n[idle]\nafter = \"1m\"\n";
        assert_eq!(
            edited(alone, Change::Cpus(None)),
            alone.replace("[vm]\ncpus = 4\n\n", "")
        );
        assert_eq!(edited("[vm]\ncpus = 4\n", Change::Cpus(None)), "");
        for (said, left) in [
            ("# Mine.\n[vm]\ncpus = 4\n", "# Mine.\n[vm]\n"),
            ("[vm] # mine\ncpus = 4\n", "[vm] # mine\n"),
            ("[vm]\n# mine\ncpus = 4\n", "[vm]\n# mine\n"),
            ("[vm]\ncpus = 4\n# mine\n", "[vm]\n# mine\n"),
        ] {
            assert_eq!(edited(said, Change::Cpus(None)), left);
        }
        // On one line with others.
        assert_eq!(
            Config::parse(&edited(
                "vm = { cpus = 4, rosetta = false }\n",
                Change::Cpus(None)
            )),
            Config::parse("vm = { rosetta = false }\n")
        );
        assert_eq!(edited("vm.cpus = 4\n", Change::Cpus(None)).trim(), "");
    }

    #[test]
    fn lists_keep_the_comments_of_what_stays() {
        let paths = |paths: &[&str]| {
            Change::Shares(Some(paths.iter().map(|path| (*path).to_owned()).collect()))
        };
        assert_eq!(
            edited(MINE, paths(&["~", "/Volumes/Work", "/opt"])),
            MINE.replace("Work\",\n", "Work\",\n    \"/opt\",\n")
        );
        let less = edited(MINE, paths(&["~"]));
        assert!(less.contains("\"~\""), "{less}");
        assert!(!less.contains("Work"), "{less}");
        assert_eq!(
            edited("", paths(&["~", "/opt"])),
            "[shares]\npaths = [\"~\", \"/opt\"]\n"
        );
    }

    #[test]
    fn a_new_section_goes_below_everything() {
        let text = format!("{MINE}# The end.\n");
        assert_eq!(
            edited(&text, Change::Rosetta(Some(false))),
            text.replace("8 GiB\"\n", "8 GiB\"\nrosetta = false\n")
        );
        assert_eq!(
            edited(&text, Change::After(Some(Duration::from_secs(60)))),
            format!("{text}\n[idle]\nafter = \"1m\"\n")
        );
    }

    #[test]
    fn projects_come_and_go() {
        let node = || Some(vec!["node_modules".to_owned()]);
        let one = edited("", Change::Hybrid("~/Git/shop".into(), node()));
        assert_eq!(
            one,
            "[hybrid.projects]\n\"~/Git/shop\" = [\"node_modules\"]\n"
        );
        let two = edited(&one, Change::Hybrid("~/api".into(), Some(Vec::new())));
        assert_eq!(two, format!("{one}\"~/api\" = []\n"));
        assert_eq!(edited(&two, Change::Hybrid("~/api".into(), None)), one);
        let wrong = Change::Hybrid("~/api".into(), Some(vec!["../x".into()]));
        let text = edit(&two, &wrong, &Config::parse(&two).unwrap()).unwrap();
        assert!(Config::parse(&text).is_err(), "and so it is not saved");
    }

    #[test]
    fn every_change_reads_back() {
        let changes = [
            Change::Cpus(Some(2)),
            Change::Memory(Some(ByteSize::mib(1536))),
            Change::Disk(Some(ByteSize::gib(1024))),
            Change::Rosetta(Some(false)),
            Change::Freeze(Some(FreezePolicy::NoTraffic)),
            Change::After(Some(Duration::from_secs(90))),
            Change::Terminal(Some("iTerm".into())),
            Change::Theme(Some(Appearance::Light)),
            Change::Login(Some(false)),
            Change::MenuBar(Some(false)),
        ];
        let text = changes
            .into_iter()
            .fold(String::new(), |text, change| edited(&text, change));
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.vm.cpus, Some(2));
        assert_eq!(config.vm.memory, Some(ByteSize::mib(1536)));
        assert_eq!(config.vm.disk, ByteSize::gib(1024));
        assert!(!config.vm.rosetta);
        assert_eq!(config.idle.freeze, FreezePolicy::NoTraffic);
        assert_eq!(config.idle.after, Duration::from_secs(90));
        assert_eq!(config.app.terminal.as_deref(), Some("iTerm"));
        assert_eq!(config.app.theme, Appearance::Light);
        assert!(!config.app.login);
        assert!(!config.app.menu_bar);
        assert_eq!(duration(Duration::from_secs(300)), "5m");
        assert_eq!(duration(Duration::from_secs(7200)), "2h");
    }

    #[test]
    fn a_wrong_file_is_left_alone() {
        let folder = tempdir("wrong");
        let paths = in_folder(&folder);
        let file = paths.config_file.clone();
        std::fs::write(&file, "[vm]\ncpu = 4\n").unwrap();
        let error = change(&paths, &Change::Cpus(Some(2))).unwrap_err();
        assert!(
            error.contains("config.toml") && error.contains("cpu"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[vm]\ncpu = 4\n");
        std::fs::write(&file, MINE).unwrap();
        let outside = Change::Hybrid("~/api".into(), Some(vec!["../x".into()]));
        assert_eq!(
            change(&paths, &outside).unwrap_err(),
            "\"../x\" is not a folder inside the project, such as \"node_modules\""
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MINE);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let folder = tempdir("link");
        let dotfiles = folder.join("dotfiles.toml");
        std::fs::write(&dotfiles, MINE).unwrap();
        std::fs::set_permissions(&dotfiles, std::fs::Permissions::from_mode(0o600)).unwrap();
        let paths = in_folder(&folder);
        let file = &paths.config_file;
        symlink(&dotfiles, file).unwrap();
        let config = change(&paths, &Change::Cpus(Some(2))).unwrap();
        assert_eq!(config.vm.cpus, Some(2));
        assert!(file.symlink_metadata().unwrap().is_symlink());
        assert_eq!(read(&paths).unwrap(), config);
        let mode = dotfiles.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_could_not_be_put_in_place_does_not_stay() {
        let folder = tempdir("fails");
        // A file takes no folder's place.
        let file = folder.join("config.json");
        std::fs::create_dir(&file).unwrap();
        std::fs::write(file.join("theirs"), "").unwrap();
        let error = save(&file, "a password").unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert!(file.join("theirs").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_file_that_was_not_there() {
        let folder = tempdir("new");
        let mut paths = in_folder(&folder);
        paths.config_file = folder.join("hidecore").join("config.toml");
        let file = &paths.config_file;
        change(&paths, &Change::Rosetta(Some(false))).unwrap();
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.starts_with("# hideCore's configuration."), "{text}");
        assert!(text.ends_with("[vm]\nrosetta = false\n"), "{text}");
        // Nor is it, once it says nothing.
        let config = change(&paths, &Change::Rosetta(None)).unwrap();
        assert_eq!(config, Config::default());
        assert!(!file.exists());
        change(&paths, &Change::Rosetta(None)).unwrap();
        assert!(!file.exists());
        // One with a word of the user's stays.
        std::fs::write(file, format!("{TEMPLATE}# Mine.\n\n[vm]\ncpus = 4\n")).unwrap();
        change(&paths, &Change::Cpus(None)).unwrap();
        let text = std::fs::read_to_string(file).unwrap();
        assert_eq!(text, format!("{TEMPLATE}# Mine.\n"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_newer_ones_setting_stays() {
        let folder = tempdir("newer");
        let paths = in_folder(&folder);
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let mark = r#"{"format":1,"version":"99.0.0","newest":{"version":"99.0.0","settings":["app.sound"]}}"#;
        std::fs::write(paths.data_dir.join("data.json"), mark).unwrap();
        std::fs::write(&paths.config_file, "[app]\nsound = true # loud\n").unwrap();
        let config = change(&paths, &Change::Login(Some(false))).unwrap();
        assert_eq!(config.passed_over.unwrap().settings, ["app.sound"]);
        assert_eq!(
            std::fs::read_to_string(&paths.config_file).unwrap(),
            "[app]\nsound = true # loud\nlogin = false\n"
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    fn in_folder(folder: &Path) -> Paths {
        let mut paths = Paths::for_home(folder);
        paths.config_file = folder.join("config.toml");
        paths
    }

    fn tempdir(name: &str) -> std::path::PathBuf {
        let folder =
            std::env::temp_dir().join(format!("hidecore-config-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn machines_have_folders_of_their_own() {
        let read_only = Change::MachineShares(Some(vec!["~/Git".into(), "/Volumes:ro".into()]));
        let text = edited("", read_only);
        assert!(
            text.contains("[machines]") && text.contains("\"/Volumes:ro\""),
            "{text}"
        );
        let text = edited(&text, Change::MachineSleep(Some(false)));
        assert!(text.contains("sleep = false"), "{text}");
        let text = edited(&text, Change::MachineShares(None));
        assert!(!text.contains("shares"), "{text}");
    }
}
