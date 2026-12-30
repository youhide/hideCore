//! `known.toml`: what no program says of itself.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    /// Docker's release that [`Self::linked`] was made for.
    pub docker: String,
    /// Files of ours in the base image, and data without a license.
    pub ours: Vec<String>,
    /// Go modules whose text does not say it clearly enough.
    pub go: BTreeMap<String, String>,
    pub pasta: Pasta,
    /// Libraries inside static programs, which leave no trace there.
    pub linked: Vec<Linked>,
}

/// The program we build that is not ours.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pasta {
    /// Its names in hideCore's folder.
    pub files: Vec<String>,
    pub version: String,
    pub license: String,
    pub from: String,
    pub source: Source,
    /// Alpine's packages that are linked into it, besides those of the base image,
    /// under licenses that do not ask for sources.
    pub alpine: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Linked {
    /// The programs it is in, by their file names.
    pub files: Vec<String>,
    pub name: String,
    /// The package of Alpine's it comes from, at the version its repository
    /// has. Otherwise all that follows is given.
    #[serde(default)]
    pub alpine: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub from: String,
    /// Its sources, the one with the license texts first.
    #[serde(default)]
    pub sources: Vec<Source>,
    /// What we change in it: files of ours.
    #[serde(default)]
    pub patches: Vec<PathBuf>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub url: String,
    pub sha256: String,
}

impl Known {
    pub fn read() -> io::Result<Self> {
        toml::from_str(include_str!("../known.toml")).map_err(io::Error::other)
    }
}
