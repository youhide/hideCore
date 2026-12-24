//! The cluster in the user's kubeconfig (ADR 0038): a cluster, a user and a context, each
//! called `hidecore`, and nothing else of the file changes. `kubectl config` would drop
//! comments and what it does not know, so they are written here, line by line. The file is
//! read as YAML before and after: where the two differ in more than ours, or it is written
//! in a way that this cannot take apart, it stays as it is.
//!
//! Who has a current context keeps it. Who has none gets ours.
//!
//! When the cluster goes, the file is again what it was, byte for byte, if nobody else wrote
//! in it. [`Before`] is what has to be known for that.

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hidecore_core::kubernetes::{Credentials, NAME};
use hidecore_core::paths::Paths;
use serde::{Deserialize, Serialize};
use yaml_rust2::{Yaml, YamlLoader};

use crate::config::save;

const CURRENT: &str = "current-context";

/// What every kubeconfig says, and some leave out.
const USUAL: [(&str, &str); 2] = [("apiVersion", "v1"), ("kind", "Config")];

/// The lists that ours are in, and what each is called there.
const LISTS: [&str; 3] = ["clusters", "contexts", "users"];

/// The one that `kubectl` reads without a `KUBECONFIG`.
pub fn usual(home: &Path) -> PathBuf {
    home.join(".kube").join("config")
}

/// Where it is noted how that one was before.
pub fn note(paths: &Paths) -> PathBuf {
    paths.data_dir.join("kubeconfig.before")
}

/// How the file was before ours was in it, kept in a file of hideCore's. Nothing of the
/// clusters in it is here, nor of the keys to them.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Before {
    /// `None`: there was no file. The whole of one that named no cluster and nobody.
    text: Option<String>,
    /// There was no folder for it.
    made_folder: bool,
    /// The lines that it had for the lists and the current context, where these said nothing.
    /// `None`: it had none.
    empty: Vec<(String, Option<String>)>,
    /// Its last line ended as the others.
    ended: bool,
    current: Option<String>,
}

impl Before {
    fn of(file: &Path) -> io::Result<Self> {
        let Some(text) = read(file)? else {
            return Ok(Self {
                made_folder: file.parent().is_some_and(|folder| !folder.exists()),
                ..Self::default()
            });
        };
        let map = parse(&text).map_err(io::Error::other)?;
        let lines = File::new(&text);
        let line = |key: &str| lines.key(key).map(|(at, _)| lines.lines[at].clone());
        let mut empty = Vec::new();
        for key in LISTS.into_iter().chain([CURRENT, "apiVersion", "kind"]) {
            if says_nothing(&map[key]) {
                empty.push((key.to_owned(), line(key)));
            }
        }
        Ok(Self {
            made_folder: false,
            ended: text.ends_with('\n'),
            current: value(&text, CURRENT),
            empty,
            text: Some(if names_nobody(&map) {
                text
            } else {
                String::new()
            }),
        })
    }

    /// What the file is to be, once ours is out of it. `None`: nothing.
    fn restore(&self, text: &str) -> Result<Option<String>, String> {
        let now = parse(text)?;
        if names_nobody(&now) {
            match &self.text {
                None => return Ok(None),
                Some(before) if names_nobody(&parse(before)?) => return Ok(Some(before.clone())),
                Some(_) => {}
            }
        }
        let mut file = File::new(text);
        for (key, line) in &self.empty {
            let is_ours = USUAL
                .iter()
                .any(|(usual, value)| key == usual && now[&**key].as_str() == Some(value));
            let of_nobody = is_ours || says_nothing(&now[&**key]);
            if let (true, Some((at, _))) = (of_nobody, file.key(key)) {
                match line {
                    Some(line) => line.clone_into(&mut file.lines[at]),
                    None => drop(file.lines.remove(at)),
                }
            }
        }
        // Whoever went over to ours goes back, if that is still there.
        let is_there = |name: &&String| {
            let contexts = now["contexts"].as_vec();
            let mut contexts = contexts.into_iter().flatten();
            contexts.any(|context| context["name"].as_str() == Some(name))
        };
        if let (true, Some(name)) = (
            says_nothing(&now[CURRENT]),
            self.current.as_ref().filter(is_there),
        ) {
            file.set_current(name)?;
        }
        let mut new = file.text();
        if !self.ended && self.text.is_some() {
            new.truncate(new.trim_end_matches(['\r', '\n']).len());
        }
        let rest = |mut map: Yaml| {
            if let Yaml::Hash(entries) = &mut map {
                for key in USUAL.map(|(key, _)| key).into_iter().chain([CURRENT]) {
                    entries.remove(&Yaml::from_str(key));
                }
            }
            others(map)
        };
        if !same(&rest(parse(&new)?), &rest(now)) {
            return Err(ODD.into());
        }
        Ok(Some(new))
    }
}

fn has_ours(map: &Yaml) -> bool {
    let is_ours = |item: &Yaml| item["name"].as_str() == Some(NAME);
    let has = |list: &str| {
        map[list]
            .as_vec()
            .is_some_and(|all| all.iter().any(is_ours))
    };
    LISTS.into_iter().any(has) || map[CURRENT].as_str() == Some(NAME)
}

fn says_nothing(value: &Yaml) -> bool {
    match value {
        Yaml::BadValue | Yaml::Null => true,
        Yaml::Array(items) => items.is_empty(),
        Yaml::String(text) => text.is_empty(),
        _ => false,
    }
}

/// Whether nobody would miss the file.
fn names_nobody(map: &Yaml) -> bool {
    let Yaml::Hash(entries) = map else {
        return true;
    };
    entries.iter().all(|(key, value)| {
        let is_usual = matches!(key.as_str(), Some("apiVersion" | "kind"));
        is_usual || says_nothing(value) || matches!(value, Yaml::Hash(map) if map.is_empty())
    })
}

/// Puts the cluster in, or in its place again. `before` is where it is noted how the file was.
/// Returns whether ours is the current one now.
pub fn install(
    file: &Path,
    before: &Path,
    port: u16,
    credentials: &Credentials,
) -> io::Result<bool> {
    let there = read(file)?.unwrap_or_default();
    if !parse(&there).is_ok_and(|map| has_ours(&map)) {
        let was = Before::of(file).map_err(|error| named(file, &error))?;
        save(before, &serde_json::to_string(&was)?)?;
    }
    changed(file, true, |text| with(text, port, credentials).map(Some))?;
    let current = value(&read(file)?.unwrap_or_default(), CURRENT);
    Ok(current.as_deref() == Some(NAME))
}

/// Takes the cluster out, and leaves the file as it was before.
pub fn remove(file: &Path, before: &Path) -> io::Result<()> {
    let was: Option<Before> = read(before)?.and_then(|text| serde_json::from_str(&text).ok());
    changed(file, false, |text| {
        let without = without(text)?;
        match &was {
            // One that somebody took ours out of already is theirs.
            Some(was) if without != text => was.restore(&without),
            _ => Ok(Some(without)),
        }
    })?;
    if was.is_some_and(|was| was.made_folder)
        && let Some(folder) = file.parent()
    {
        // What `kubectl` put there beside it was of our cluster too, if there is no other.
        if !file.exists() {
            let _ = std::fs::remove_dir_all(folder.join("cache"));
        }
        let _ = std::fs::remove_dir(folder);
    }
    match std::fs::remove_file(before) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The cluster by itself, for a file that is all ours.
pub fn alone(port: u16, credentials: &Credentials) -> String {
    with("", port, credentials).expect("what is written here can be read")
}

fn read(file: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn named(file: &Path, error: &dyn std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {error}", file.display()))
}

/// Changes the file as `kubectl` does, with a file beside it that keeps others out meanwhile.
fn changed(
    file: &Path,
    make: bool,
    change: impl FnOnce(&str) -> Result<Option<String>, String>,
) -> io::Result<()> {
    let named = |error: &dyn std::fmt::Display| named(file, error);
    if !make && read(file).map_err(|error| named(&error))?.is_none() {
        return Ok(());
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let _alone = Lock::new(file).map_err(|error| named(&error))?;
    let before = read(file).map_err(|error| named(&error))?;
    let text = before.clone().unwrap_or_default();
    let Some(new) = change(&text).map_err(|error| named(&error))? else {
        return std::fs::remove_file(file).map_err(|error| named(&error));
    };
    if before.as_deref() == Some(&new) {
        return Ok(());
    }
    #[cfg(unix)]
    if before.is_some() {
        // A key is about to be in it.
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(file)?.permissions().mode();
        if mode & 0o077 != 0 {
            std::fs::set_permissions(file, PermissionsExt::from_mode(mode & 0o700))?;
        }
    }
    save(file, &new).map_err(|error| named(&error))
}

/// `config.lock`, as `kubectl` makes it.
struct Lock(PathBuf);

impl Lock {
    fn new(file: &Path) -> io::Result<Self> {
        let mut lock = file.to_owned().into_os_string();
        lock.push(".lock");
        let lock = PathBuf::from(lock);
        for _ in 0..30 {
            match OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(_) => return Ok(Self(lock)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other(format!(
            "another program is changing it. If none is, delete {}",
            lock.display()
        )))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What the file says, as one map. An empty file says nothing.
fn parse(text: &str) -> Result<Yaml, String> {
    let mut documents = YamlLoader::load_from_str(text).map_err(|error| error.to_string())?;
    match documents.len() {
        0 => Ok(Yaml::Hash(Default::default())),
        1 => match documents.remove(0) {
            Yaml::Null => Ok(Yaml::Hash(Default::default())),
            map @ Yaml::Hash(_) => Ok(map),
            _ => Err("it is no kubeconfig".into()),
        },
        _ => Err("it has more than one document".into()),
    }
}

/// What `key` holds, where that is a name.
fn value(text: &str, key: &str) -> Option<String> {
    let value = parse(text).ok()?[key].as_str()?.to_owned();
    (!value.is_empty()).then_some(value)
}

/// The same without ours, to compare.
fn others(mut map: Yaml) -> Yaml {
    let Yaml::Hash(entries) = &mut map else {
        return map;
    };
    for (key, value) in entries.iter_mut() {
        let key = key.as_str().unwrap_or_default();
        if key == CURRENT && value.as_str() == Some(NAME) {
            *value = Yaml::Null;
        }
        if let (true, Yaml::Array(items)) = (LISTS.contains(&key), value) {
            items.retain(|item| item["name"].as_str() != Some(NAME));
        }
    }
    // Written as nothing, or not at all.
    let is_nothing = |key: &Yaml, value: &Yaml| {
        let key = key.as_str().unwrap_or_default();
        says_nothing(value) && (key == CURRENT || LISTS.contains(&key))
    };
    let kept = std::mem::take(entries);
    entries.extend(
        kept.into_iter()
            .filter(|(key, value)| !is_nothing(key, value)),
    );
    map
}

fn with(text: &str, port: u16, credentials: &Credentials) -> Result<String, String> {
    let Credentials {
        authority,
        certificate,
        key,
    } = credentials;
    let ours = [
        format!(
            "- cluster:\n    certificate-authority-data: {authority}\n    server: \
             https://127.0.0.1:{port}\n  name: {NAME}\n"
        ),
        format!("- context:\n    cluster: {NAME}\n    user: {NAME}\n  name: {NAME}\n"),
        format!(
            "- name: {NAME}\n  user:\n    client-certificate-data: {certificate}\n    \
             client-key-data: {key}\n"
        ),
    ];
    let before = parse(text)?;
    let mut file = File::new(text);
    if before["apiVersion"].is_badvalue() {
        file.lines.insert(0, "apiVersion: v1".into());
    }
    if before["kind"].is_badvalue() {
        file.lines
            .insert(1.min(file.lines.len()), "kind: Config".into());
    }
    for (list, ours) in LISTS.iter().zip(&ours) {
        file.put(list, &before[*list], Some(ours))?;
    }
    if value(text, CURRENT).is_none() {
        file.set_current(NAME)?;
    }
    let after = file.text();
    let read = parse(&after)?;
    let mut expected = others(before);
    if let Yaml::Hash(entries) = &mut expected {
        for (key, value) in USUAL {
            entries
                .entry(Yaml::from_str(key))
                .or_insert_with(|| Yaml::from_str(value));
        }
    }
    let has = |list: &str| {
        let items = read[list].as_vec();
        let of_ours = |item: &&Yaml| item["name"].as_str() == Some(NAME);
        items.is_some_and(|items| items.iter().filter(of_ours).count() == 1)
    };
    if !LISTS.into_iter().all(has) || !same(&others(read), &expected) {
        return Err(ODD.into());
    }
    Ok(after)
}

fn without(text: &str) -> Result<String, String> {
    let before = parse(text)?;
    if !has_ours(&before) {
        return Ok(text.to_owned());
    }
    let mut file = File::new(text);
    for list in LISTS {
        file.put(list, &before[list], None)?;
    }
    if value(text, CURRENT).as_deref() == Some(NAME) {
        file.set_current("")?;
    }
    let after = file.text();
    let read = parse(&after)?;
    if has_ours(&read) || !same(&others(read), &others(before)) {
        return Err(ODD.into());
    }
    Ok(after)
}

/// In whatever order the keys come.
fn same(one: &Yaml, other: &Yaml) -> bool {
    match (one, other) {
        (Yaml::Hash(one), Yaml::Hash(other)) => {
            one.len() == other.len()
                && one
                    .iter()
                    .all(|(key, value)| other.get(key).is_some_and(|other| same(value, other)))
        }
        (one, other) => one == other,
    }
}

/// Of a file that is right, but not written as `kubectl` writes it.
const ODD: &str = "it is written in a way that hideCore does not change";

/// The file's lines, without their ends.
struct File {
    lines: Vec<String>,
    end: &'static str,
}

impl File {
    fn new(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
            end: if text.contains("\r\n") { "\r\n" } else { "\n" },
        }
    }

    fn text(&self) -> String {
        let mut text = self.lines.join(self.end);
        if !text.is_empty() {
            text.push_str(self.end);
        }
        text
    }

    /// The line of a key at the top, and what is behind its colon.
    fn key(&self, key: &str) -> Option<(usize, String)> {
        self.lines.iter().enumerate().find_map(|(at, line)| {
            let rest = line.strip_prefix(key)?.strip_prefix(':')?;
            let rest = rest.split(" #").next().unwrap_or_default().trim();
            Some((at, rest.to_owned()))
        })
    }

    /// Where a file without the key gets it: before what may end it.
    fn end_of_all(&self) -> usize {
        let is_end = |line: &String| line.trim_end() == "...";
        let end = self.lines.iter().position(is_end);
        end.unwrap_or(self.lines.len())
    }

    fn set_current(&mut self, name: &str) -> Result<(), String> {
        let line = if name.is_empty() {
            format!("{CURRENT}: \"\"")
        } else {
            format!("{CURRENT}: {name}")
        };
        match self.key(CURRENT) {
            Some((at, _)) => self.lines[at] = line,
            None if name.is_empty() => {}
            None => {
                let end = self.end_of_all();
                self.lines.insert(end, line);
            }
        }
        Ok(())
    }

    /// Puts `ours` into a list, in place of the one of our name or at the end. `None` takes
    /// that one out. `now` is what the list holds.
    fn put(&mut self, list: &str, now: &Yaml, ours: Option<&str>) -> Result<(), String> {
        let empty = Vec::new();
        let items = match now {
            Yaml::BadValue | Yaml::Null => &empty,
            Yaml::Array(items) => items,
            _ => return Err(ODD.into()),
        };
        let new: Vec<String> = ours
            .into_iter()
            .flat_map(str::lines)
            .map(str::to_owned)
            .collect();
        let Some((key, rest)) = self.key(list) else {
            if !items.is_empty() {
                return Err(ODD.into());
            }
            if !new.is_empty() {
                let end = self.end_of_all();
                self.lines
                    .splice(end..end, std::iter::once(format!("{list}:")).chain(new));
            }
            return Ok(());
        };
        if items.is_empty() {
            if !matches!(&*rest, "" | "[]" | "null" | "~") {
                return Err(ODD.into());
            }
            if !new.is_empty() {
                self.lines[key] = format!("{list}:");
                self.lines.splice(key + 1..key + 1, new);
            }
            return Ok(());
        }
        if !rest.is_empty() {
            return Err(ODD.into());
        }
        let blocks = self.blocks(key + 1);
        if blocks.len() != items.len() {
            return Err(ODD.into());
        }
        // In step with the others, which may stand further in.
        let first = &self.lines[blocks[0].start];
        let indent = first[..first.len() - first.trim_start().len()].to_owned();
        let new = new.iter().map(|line| format!("{indent}{line}"));
        let mine = items
            .iter()
            .position(|item| item["name"].as_str() == Some(NAME));
        let last = blocks.last().expect("as many as items").end;
        match mine {
            Some(mine) => drop(self.lines.splice(blocks[mine].clone(), new)),
            None => drop(self.lines.splice(last..last, new)),
        }
        if ours.is_none() && mine.is_some() && items.len() == 1 {
            self.lines[key] = format!("{list}: []");
        }
        Ok(())
    }

    /// The lines of each item of the list that begins at `from`. Comments and empty lines
    /// behind the last one are nobody's.
    fn blocks(&self, from: usize) -> Vec<std::ops::Range<usize>> {
        let mut blocks: Vec<std::ops::Range<usize>> = Vec::new();
        let mut indent = None;
        for (at, line) in self.lines.iter().enumerate().skip(from) {
            let text = line.trim_start();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            let depth = line.len() - text.len();
            let is_item = text == "-" || text.starts_with("- ");
            if is_item && *indent.get_or_insert(depth) == depth {
                blocks.push(at..at + 1);
            } else if depth == 0 || indent.is_none() {
                break;
            } else if let Some(block) = blocks.last_mut() {
                block.end = at + 1;
            }
        }
        blocks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> Credentials {
        Credentials {
            authority: "QQ==".into(),
            certificate: "Qg==".into(),
            key: "Qw==".into(),
        }
    }

    const MINE: &str = "# Work.
apiVersion: v1
kind: Config
clusters:
# The big one.
- cluster:
    server: https://10.0.0.1:6443
    odd-field: 7
  name: work
- cluster:
    server: https://example.org
  name: other
contexts:
- context:
    cluster: work
    user: me
  name: work
current-context: work
preferences: {}
users:
- name: me
  user:
    exec:
      apiVersion: client.authentication.k8s.io/v1
      args:
      - get-token
      command: tool
# The end.
";

    #[test]
    fn it_goes_in_and_out_and_nothing_else_changes() {
        let there = with(MINE, 6443, &credentials()).unwrap();
        let read = parse(&there).unwrap();
        assert_eq!(read["clusters"][2]["name"].as_str(), Some(NAME));
        assert_eq!(
            read["clusters"][2]["cluster"]["server"].as_str(),
            Some("https://127.0.0.1:6443")
        );
        assert_eq!(
            read["users"][1]["user"]["client-key-data"].as_str(),
            Some("Qw==")
        );
        assert_eq!(read[CURRENT].as_str(), Some("work"), "theirs stays");
        for line in MINE.lines() {
            assert!(there.contains(line), "{line}");
        }
        // Again, on another port: in place.
        let again = with(&there, 7000, &credentials()).unwrap();
        assert_eq!(again, there.replace("127.0.0.1:6443", "127.0.0.1:7000"));
        assert_eq!(without(&again).unwrap(), MINE);
    }

    #[test]
    fn who_has_no_current_one_gets_ours() {
        for text in [
            "",
            "apiVersion: v1\nkind: Config\nclusters: null\ncontexts: []\nusers: null\n\
             current-context: \"\"\npreferences: {}\n",
            MINE.replace("current-context: work\n", "").as_str(),
        ] {
            let there = with(text, 6443, &credentials()).unwrap();
            let read = parse(&there).unwrap();
            assert_eq!(read[CURRENT].as_str(), Some(NAME), "{there}");
            assert_eq!(read["kind"].as_str(), Some("Config"));
            let gone = parse(&without(&there).unwrap()).unwrap();
            assert_eq!(gone[CURRENT].as_str().unwrap_or_default(), "");
            assert!(
                gone["contexts"]
                    .as_vec()
                    .is_none_or(|all| { all.iter().all(|one| one["name"].as_str() != Some(NAME)) })
            );
        }
        assert!(alone(6443, &credentials()).starts_with("apiVersion: v1\nkind: Config\n"));
    }

    #[test]
    fn lists_that_stand_further_in_and_other_line_ends() {
        let text = "apiVersion: v1\r\nkind: Config\r\nclusters:\r\n  - name: a\r\n    \
                    cluster:\r\n      server: https://a\r\ncontexts: []\r\nusers: []\r\n\
                    current-context: a\r\n";
        let there = with(text, 6443, &credentials()).unwrap();
        assert!(there.contains("\r\n  - cluster:\r\n      certificate-authority-data: QQ=="));
        assert!(!there.replace("\r\n", "").contains('\n'));
        assert_eq!(without(&there).unwrap(), text);
    }

    #[test]
    fn it_is_what_it_was_byte_for_byte() {
        let home = tempfile::tempdir().unwrap();
        let (file, note) = (home.path().join("config"), home.path().join("note"));
        for text in [
            "",
            "# Mine.\n",
            "apiVersion: v1\nkind: Config\nclusters: null\ncontexts: []\nusers: null\n\
             current-context: \"\"\npreferences: {}\n",
            "users:\n- name: me\n  user: {}\nclusters: ~\n",
            MINE,
            MINE.trim_end(),
            &MINE.replace("current-context: work\n", ""),
            &MINE.replace("current-context: work", "current-context: ''"),
            &MINE.replace('\n', "\r\n"),
        ] {
            std::fs::write(&file, text).unwrap();
            for _ in 0..2 {
                install(&file, &note, 6443, &credentials()).unwrap();
            }
            assert_ne!(read(&file).unwrap().unwrap(), text);
            remove(&file, &note).unwrap();
            assert_eq!(read(&file).unwrap().unwrap(), text);
            // Again changes nothing.
            remove(&file, &note).unwrap();
            assert_eq!(read(&file).unwrap().unwrap(), text);
        }
    }

    #[test]
    fn what_others_wrote_meanwhile_stays() {
        let home = tempfile::tempdir().unwrap();
        let (file, note) = (home.path().join("config"), home.path().join("note"));
        // They went over to ours.
        std::fs::write(&file, MINE).unwrap();
        install(&file, &note, 6443, &credentials()).unwrap();
        let there = read(&file).unwrap().unwrap();
        let theirs = there.replace("current-context: work", "current-context: hidecore");
        std::fs::write(&file, theirs).unwrap();
        remove(&file, &note).unwrap();
        assert_eq!(read(&file).unwrap().unwrap(), MINE);
        // Into a file that we made.
        std::fs::remove_file(&file).unwrap();
        install(&file, &note, 6443, &credentials()).unwrap();
        let there = read(&file).unwrap().unwrap();
        let theirs = there.replace("users:\n", "users:\n- name: me\n  user: {}\n");
        std::fs::write(&file, theirs).unwrap();
        remove(&file, &note).unwrap();
        let left = read(&file).unwrap().unwrap();
        assert_eq!(
            parse(&left).unwrap()["users"][0]["name"].as_str(),
            Some("me")
        );
        assert!(!left.contains(NAME));
    }

    #[test]
    fn what_cannot_be_taken_apart_stays() {
        for text in [
            r#"{"clusters": [{"name": "a", "cluster": {}}]}"#,
            "clusters: [{name: a, cluster: {}}]\n",
            "clusters:\n- name: a\n---\nclusters: []\n",
            "clusters: {a: b}\n",
            "- a list\n",
            "clusters: [\n",
            "\"clusters\":\n- name: a\n",
        ] {
            assert!(with(text, 6443, &credentials()).is_err(), "{text}");
        }
    }

    #[test]
    fn on_the_disk() {
        let home = tempfile::tempdir().unwrap();
        let file = usual(home.path());
        let note = home.path().join("note");
        let install = |file: &Path, port, credentials: &Credentials| {
            super::install(file, &note, port, credentials)
        };
        let remove = |file: &Path| super::remove(file, &note);
        remove(&file).unwrap();
        assert!(
            !file.parent().unwrap().exists(),
            "nothing to do, nothing made"
        );
        assert!(install(&file, 6443, &credentials()).unwrap());
        // It begins again, as with every start of the engine.
        assert!(install(&file, 6443, &credentials()).unwrap());
        std::fs::create_dir_all(file.with_file_name("cache/http")).unwrap();
        remove(&file).unwrap();
        assert!(!file.parent().unwrap().exists() && !note.exists());
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, MINE).unwrap();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o644)).unwrap();
            || std::fs::metadata(&file).unwrap().permissions().mode() & 0o777
        };
        assert!(!install(&file, 6443, &credentials()).unwrap());
        #[cfg(unix)]
        assert_eq!(mode(), 0o600);
        remove(&file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MINE);
        // Somebody else is at it, and stays so.
        let lock = file.with_extension("lock");
        std::fs::write(&lock, "").unwrap();
        let why = install(&file, 6443, &credentials())
            .unwrap_err()
            .to_string();
        assert!(why.contains("another program is changing it"), "{why}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MINE);
    }
}
