//! Which hideCore the data folder is for (ADR 0022). An older one must not
//! open data that a newer one changed: Docker, for one, changes its own and
//! never back.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Goes up when an older hideCore could not use the data any more.
pub const FORMAT: u32 = 1;

const FILE: &str = "data.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    format: u32,
    /// The hideCore that used it last.
    version: String,
}

/// Whether this hideCore can use the data in `folder`. The error says why
/// not, to the user.
pub fn check(folder: &Path) -> io::Result<()> {
    check_as(folder, FORMAT)
}

fn check_as(folder: &Path, format: u32) -> io::Result<()> {
    let text = match std::fs::read(folder.join(FILE)) {
        Ok(text) => text,
        // New, or from before there was a mark.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mark: Mark = serde_json::from_slice(&text).map_err(|error| {
        io::Error::other(format!(
            "{} is not right: {error}",
            folder.join(FILE).display()
        ))
    })?;
    if mark.format > format {
        return Err(io::Error::other(format!(
            "your containers and images were last used by hideCore {}, and this older one, {}, \
             could damage them: update hideCore",
            mark.version,
            env!("CARGO_PKG_VERSION")
        )));
    }
    Ok(())
}

/// Checks, and says that this hideCore uses the data from now on.
pub fn claim(folder: &Path) -> io::Result<()> {
    check(folder)?;
    let mark = Mark {
        format: FORMAT,
        version: env!("CARGO_PKG_VERSION").to_owned(),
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
    fn an_older_one_leaves_newer_data_alone() {
        let folder = std::env::temp_dir().join(format!("hidecore-data-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        check(&folder).expect("new data");
        claim(&folder).unwrap();
        claim(&folder).expect("the same again");
        check_as(&folder, FORMAT + 1).expect("a newer one takes it");
        let error = check_as(&folder, FORMAT - 1).unwrap_err().to_string();
        assert!(error.contains(env!("CARGO_PKG_VERSION")), "{error}");
        std::fs::write(folder.join(FILE), "{").unwrap();
        assert!(claim(&folder).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
