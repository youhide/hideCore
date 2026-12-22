//! What hideCore's packages carry from others, with their licenses: the
//! format of `licenses.json`, which `hidecore-licenses` writes when the app is
//! packaged and the app shows.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name in the package's resources.
pub const FILE: &str = "licenses.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// Libraries in hideCore's own programs.
    HideCore,
    /// The Linux system in the VM.
    Vm,
    /// Docker's programs, in the VM and on the host.
    Docker,
}

impl Part {
    pub const ALL: [Self; 3] = [Self::HideCore, Self::Vm, Self::Docker];

    pub fn title(self) -> &'static str {
        match self {
            Self::HideCore => "In hideCore's own programs",
            Self::Vm if cfg!(target_os = "linux") => "The Linux system that Docker runs in",
            Self::Vm => "The Linux system in the VM",
            Self::Docker => "Docker",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub part: Part,
    pub name: String,
    pub version: String,
    /// An SPDX expression.
    pub license: String,
    /// Where it comes from: a web address.
    pub from: String,
    /// Whether its sources go with each release, in an archive.
    #[serde(default)]
    pub sources: bool,
    /// Its license texts and notices, as numbers of [`Licenses::texts`].
    pub texts: Vec<usize>,
}

/// Every program once, and every text once: most share theirs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Licenses {
    pub programs: Vec<Program>,
    pub texts: Vec<String>,
}

impl Licenses {
    /// Reads a package's. `None` where there is none, as in a local build.
    pub fn read(file: &Path) -> io::Result<Option<Self>> {
        match std::fs::read(file) {
            Ok(text) => serde_json::from_slice(&text)
                .map(Some)
                .map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Adds a program with its texts. One that is there already gets the texts
    /// it did not have.
    pub fn add(&mut self, mut program: Program, texts: Vec<String>) {
        program.texts = texts.into_iter().map(|text| self.text(text)).collect();
        let same = |one: &&mut Program| {
            (one.part, &one.name, &one.version) == (program.part, &program.name, &program.version)
        };
        if let Some(one) = self.programs.iter_mut().find(same) {
            one.sources |= program.sources;
            for text in program.texts {
                if !one.texts.contains(&text) {
                    one.texts.push(text);
                }
            }
        } else {
            self.programs.push(program);
        }
    }

    fn text(&mut self, text: String) -> usize {
        let found = self.texts.iter().position(|one| *one == text);
        found.unwrap_or_else(|| {
            self.texts.push(text);
            self.texts.len() - 1
        })
    }

    /// Takes in what another list has.
    pub fn merge(&mut self, other: Self) {
        for program in other.programs {
            let texts = program.texts.iter().map(|text| other.texts[*text].clone());
            let texts = texts.collect();
            self.add(program, texts);
        }
    }

    /// In the order they are shown.
    pub fn sort(&mut self) {
        self.programs.sort_by_cached_key(|program| {
            let name = program.name.to_lowercase();
            (program.part, name, program.version.clone())
        });
    }

    /// The programs of each part.
    pub fn parts(&self) -> BTreeMap<Part, Vec<&Program>> {
        let mut parts = BTreeMap::<_, Vec<_>>::new();
        for program in &self.programs {
            parts.entry(program.part).or_default().push(program);
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(part: Part, name: &str) -> Program {
        Program {
            part,
            name: name.into(),
            version: "1.0".into(),
            license: "MIT".into(),
            from: "https://example.com".into(),
            sources: false,
            texts: Vec::new(),
        }
    }

    #[test]
    fn programs_and_texts_are_there_once() {
        let mut one = Licenses::default();
        one.add(program(Part::Vm, "zlib"), vec!["Z".into()]);
        one.add(program(Part::Docker, "runc"), vec!["A".into(), "N".into()]);
        let mut other = Licenses::default();
        other.add(program(Part::Docker, "runc"), vec!["B".into(), "A".into()]);
        other.add(program(Part::Vm, "Busybox"), vec!["G".into()]);
        one.merge(other);
        one.sort();
        let names: Vec<_> = one.programs.iter().map(|one| &*one.name).collect();
        assert_eq!(names, ["Busybox", "zlib", "runc"]);
        let texts = one.programs[2].texts.iter().map(|text| &*one.texts[*text]);
        assert_eq!(texts.collect::<Vec<_>>(), ["A", "N", "B"]);
        assert_eq!(one.texts.len(), 5);
        assert_eq!(one.parts()[&Part::Vm].len(), 2);
    }

    #[test]
    fn a_local_build_has_none() {
        let read = Licenses::read(Path::new("/nowhere/licenses.json"));
        assert_eq!(read.unwrap(), None);
    }
}
