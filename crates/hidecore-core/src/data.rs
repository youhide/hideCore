//! Which hideCore the data folder is for (ADR 0022). An older one must not
//! open data that a newer one changed: Docker, for one, changes its own and
//! never back.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::SETTINGS;

/// Goes up when an older hideCore could not use the data any more. Data has the lowest that it
/// needs: a Mac's goes from 1 to 3.
const FORMAT: u32 = MACHINES_DISK;

/// What data has that hideCore 0.1 can use too.
const FIRST: u32 = 1;

/// On Linux the containers' files belong to IDs that hideCore 0.1 would not choose
/// ([`crate::subids`]).
pub const OWN_IDS: u32 = 2;

/// In a VM there are machines on a disk of their own (ADR 0037), which an older one would not
/// see.
pub const MACHINES_DISK: u32 = 3;

const FILE: &str = "data.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    format: u32,
    /// The hideCore that used it last.
    version: String,
    /// The newest that ever did. hideCore 0.6.0 and older leave it out.
    #[serde(default)]
    newest: Option<Newest>,
}

/// The newest hideCore that used the data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Newest {
    pub version: String,
    /// Every setting it knows, as in [`crate::config::SETTINGS`]: an older one passes over
    /// those it does not know itself, and only those, so a mistake in typing stays one.
    pub settings: Vec<String>,
}

impl Newest {
    fn this() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            settings: SETTINGS.map(String::from).to_vec(),
        }
    }

    /// The one that used the data in `folder`, if it is newer than this hideCore.
    pub fn of(folder: &Path) -> Option<Self> {
        let newest = read(folder).ok()??.newest?;
        (number(&newest.version) > number(env!("CARGO_PKG_VERSION"))).then_some(newest)
    }
}

/// `0.10.1` to compare by.
fn number(version: &str) -> Vec<u32> {
    let parts = version.split(|c: char| !c.is_ascii_digit()).take(3);
    parts.map_while(|part| part.parse().ok()).collect()
}

/// Whether this hideCore can use the data in `folder`. The error says why
/// not, to the user.
pub fn check(folder: &Path) -> io::Result<()> {
    check_as(folder, FORMAT).map(drop)
}

/// What the folder's mark says. `None` where there is none yet.
fn read(folder: &Path) -> io::Result<Option<Mark>> {
    let text = match std::fs::read(folder.join(FILE)) {
        Ok(text) => text,
        // New, or from before there was a mark.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    serde_json::from_slice(&text).map(Some).map_err(|error| {
        io::Error::other(format!(
            "{} is not right: {error}",
            folder.join(FILE).display()
        ))
    })
}

/// Returns the format it has. `None` where there is no mark yet.
fn check_as(folder: &Path, format: u32) -> io::Result<Option<u32>> {
    let Some(mark) = read(folder)? else {
        return Ok(None);
    };
    if mark.format > format {
        return Err(io::Error::other(format!(
            "your containers and images were last used by hideCore {}, and this older one, {}, \
             could damage them: update hideCore",
            mark.version,
            env!("CARGO_PKG_VERSION")
        )));
    }
    Ok(Some(mark.format))
}

/// Checks, and says that this hideCore uses the data from now on.
pub fn claim(folder: &Path) -> io::Result<()> {
    let format = check_as(folder, FORMAT)?.unwrap_or(FIRST);
    mark(folder, format)
}

/// Keeps every hideCore away from the data that does not know `format`.
pub fn not_before(format: u32, folder: &Path) -> io::Result<()> {
    if check_as(folder, FORMAT)? >= Some(format) {
        return Ok(());
    }
    mark(folder, format)
}

fn mark(folder: &Path, format: u32) -> io::Result<()> {
    let mark = Mark {
        format,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        newest: Some(Newest::of(folder).unwrap_or_else(Newest::this)),
    };
    // In one step: half a mark would keep every version out.
    let partial = folder.join("data.json.partial");
    std::fs::write(&partial, serde_json::to_vec(&mark)?)?;
    std::fs::rename(partial, folder.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_stays_known() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        assert_eq!(Newest::of(folder), None);
        claim(folder).unwrap();
        assert_eq!(Newest::of(folder), None, "this one");
        let newer = Mark {
            format: FIRST,
            version: "99.10.0".into(),
            newest: Some(Newest {
                version: "99.10.0".into(),
                settings: vec!["app.sound".into()],
            }),
        };
        std::fs::write(folder.join(FILE), serde_json::to_vec(&newer).unwrap()).unwrap();
        // Again and again: this one claims it each time it starts.
        for _ in 0..2 {
            claim(folder).unwrap();
            assert_eq!(Newest::of(folder), newer.newest);
        }
        // As hideCore 0.6 leaves it.
        std::fs::write(folder.join(FILE), r#"{"format":1,"version":"0.6.0"}"#).unwrap();
        claim(folder).unwrap();
        assert_eq!(read(folder).unwrap().unwrap().newest, Some(Newest::this()));
        assert!(
            number("0.10.0") > number("0.9.12")
                && number("1.0.0") == number("v1.0.0-2"[1..].into())
        );
    }

    #[test]
    fn an_older_one_leaves_newer_data_alone() {
        let folder = std::env::temp_dir().join(format!("hidecore-data-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        check(&folder).expect("new data");
        claim(&folder).unwrap();
        claim(&folder).expect("the same again");
        check_as(&folder, FIRST).expect("an older one takes it");
        for format in [OWN_IDS, MACHINES_DISK] {
            not_before(format, &folder).unwrap();
            claim(&folder).expect("it stays as it is");
            check_as(&folder, FORMAT + 1).expect("a newer one takes it");
            let error = check_as(&folder, format - 1).unwrap_err().to_string();
            assert!(error.contains(env!("CARGO_PKG_VERSION")), "{error}");
        }
        not_before(OWN_IDS, &folder).unwrap();
        assert_eq!(check_as(&folder, FORMAT).unwrap(), Some(MACHINES_DISK));
        std::fs::write(folder.join(FILE), "{").unwrap();
        assert!(claim(&folder).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
