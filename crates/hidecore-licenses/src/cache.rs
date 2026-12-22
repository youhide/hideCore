//! Downloads, each kept under a name of its own and checked against what is
//! known of it, by the system's `curl`.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256, Sha512};

pub struct Cache {
    folder: PathBuf,
}

/// Compares a file with its checksum in hexadecimal, SHA-256 or SHA-512 by its
/// length. One that is wrong is deleted.
pub fn check(file: &Path, expected: &str) -> io::Result<()> {
    let mut content = Vec::new();
    fs::File::open(file)?.read_to_end(&mut content)?;
    let found = if expected.len() == 128 {
        hex(&Sha512::digest(&content))
    } else {
        hex(&Sha256::digest(&content))
    };
    if found == expected {
        return Ok(());
    }
    fs::remove_file(file)?;
    Err(io::Error::other(format!(
        "{}: its checksum is {found}, not {expected}",
        file.display()
    )))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Cache {
    pub fn new(folder: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&folder)?;
        Ok(Self { folder })
    }

    /// Where the download called `name` is, once it is there.
    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    pub fn get(&self, url: &str, name: &str) -> io::Result<PathBuf> {
        self.get_all(&[(url.to_owned(), name.to_owned())])?;
        Ok(self.path(name))
    }

    pub fn get_checked(&self, url: &str, name: &str, sum: &str) -> io::Result<PathBuf> {
        let file = self.get(url, name)?;
        check(&file, sum)?;
        Ok(file)
    }

    /// Fetches what is missing of many, several at a time.
    pub fn get_all(&self, wanted: &[(String, String)]) -> io::Result<()> {
        let mut config = String::new();
        let mut missing = Vec::new();
        for (url, name) in wanted {
            let file = self.path(name);
            if file.exists() || missing.contains(&file) {
                continue;
            }
            fs::create_dir_all(file.parent().expect("in the cache"))?;
            let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
            config += &format!(
                "url = \"{}\"\noutput = \"{}.partial\"\n",
                quoted(url),
                quoted(&file.to_string_lossy())
            );
            missing.push(file);
        }
        if missing.is_empty() {
            return Ok(());
        }
        let mut curl = Command::new("curl")
            .args(["-sSfL", "--retry", "6", "--retry-all-errors"])
            .args(["--parallel", "--parallel-max", "8", "--fail-early"])
            .args(["--config", "-"])
            .stdin(Stdio::piped())
            .spawn()?;
        let mut input = curl.stdin.take().expect("a pipe");
        input.write_all(config.as_bytes())?;
        drop(input);
        if !curl.wait()?.success() {
            return Err(io::Error::other(format!(
                "downloading {} files, such as {}",
                missing.len(),
                missing[0].display()
            )));
        }
        for file in missing {
            let mut partial = file.clone().into_os_string();
            partial.push(".partial");
            fs::rename(partial, file)?;
        }
        Ok(())
    }
}

/// Runs a program and returns what it printed.
pub fn output(command: &mut Command) -> io::Result<Vec<u8>> {
    let output = command.stderr(Stdio::inherit()).output()?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let program = command.get_program().to_string_lossy();
    Err(io::Error::other(format!("{program}: {}", output.status)))
}

/// License texts in a source archive, near its top.
pub fn texts_in(archive: &Path) -> io::Result<Vec<String>> {
    let list = output(Command::new("tar").arg("-tf").arg(archive))?;
    let list = String::from_utf8_lossy(&list).into_owned();
    let wanted = list.lines().filter(|name| {
        let depth = name.trim_start_matches("./").matches('/').count();
        let folder = name.rsplit_once('/').map_or("", |(folder, _)| folder);
        let kept = folder.to_lowercase();
        let near = depth <= 1 || depth <= 3 && kept.contains("licen");
        let inside = !name.starts_with('/') && name.split('/').all(|part| part != "..");
        near && inside && !name.ends_with('/') && crate::texts::is_license(name)
    });
    let wanted: Vec<_> = wanted.collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    // All in one go: reading some of these takes many seconds.
    let mut folder = archive.to_owned().into_os_string();
    folder.push(".texts");
    let folder = PathBuf::from(folder);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir(&folder)?;
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(archive).arg("-C").arg(&folder).arg("--");
    output(tar.args(&wanted))?;
    let mut texts = Vec::new();
    for name in wanted {
        let file = folder.join(name);
        // Not a link: it would lead to another of them, or away.
        if fs::symlink_metadata(&file)?.is_file() {
            let text = crate::texts::clean(&fs::read(file)?);
            if !text.is_empty() && !texts.contains(&text) {
                texts.push(text);
            }
        }
    }
    fs::remove_dir_all(folder)?;
    Ok(texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_file_is_not_kept() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("file");
        fs::write(&file, "abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        check(&file, abc).unwrap();
        fs::write(&file, "abd").unwrap();
        assert!(check(&file, abc).is_err());
        assert!(!file.exists());
    }
}
