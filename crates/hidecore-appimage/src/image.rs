//! The squashfs after this program, in the same file.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use backhand::{FilesystemReader, InnerNode};

/// What says in an image which version it is, as other programs read it, too.
const VERSION: &str = "X-AppImage-Version=";
const ENTRY: &str = "/io.github.youhide.hidecore.desktop";

pub struct Image {
    /// Where it begins: right after the program.
    pub offset: u64,
    files: FilesystemReader<'static>,
}

impl Image {
    pub fn open(file: &Path) -> io::Result<Self> {
        let mut program = File::open(file)?;
        let offset = end_of_program(&mut program)?;
        if program.metadata()?.len() <= offset {
            return Err(io::Error::other(
                "this is no AppImage: nothing comes after it",
            ));
        }
        let files = FilesystemReader::from_reader_with_offset(BufReader::new(program), offset);
        Ok(Self {
            offset,
            files: files.map_err(io::Error::other)?,
        })
    }

    /// The version it says it is of.
    pub fn version(&self) -> io::Result<String> {
        let unknown = || io::Error::other("it does not say which version it is");
        let node = self
            .files
            .files()
            .find(|node| node.fullpath == Path::new(ENTRY));
        let Some(InnerNode::File(file)) = node.map(|node| &node.inner) else {
            return Err(unknown());
        };
        let mut text = String::new();
        let limit = 64 * 1024;
        self.files
            .file(file)
            .reader()
            .take(limit)
            .read_to_string(&mut text)?;
        let version = text.lines().find_map(|line| line.strip_prefix(VERSION));
        version
            .map(|version| version.trim().to_owned())
            .ok_or_else(unknown)
    }

    /// Writes what is below the folder `inside` to `to`, which is made.
    pub fn unpack(&self, inside: &str, to: &Path) -> io::Result<()> {
        let inside = Path::new("/").join(inside);
        let mut found = false;
        for node in self.files.files() {
            let Ok(below) = node.fullpath.strip_prefix(&inside) else {
                continue;
            };
            // It is ours, and still nothing in it gets outside.
            if !below
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(io::Error::other(format!(
                    "{} in it",
                    node.fullpath.display()
                )));
            }
            found = true;
            let target: PathBuf = to.join(below);
            let mode = fs::Permissions::from_mode(u32::from(node.header.permissions) & 0o777);
            match &node.inner {
                InnerNode::Dir(_) => {
                    fs::create_dir_all(&target)?;
                    fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
                }
                InnerNode::File(file) => {
                    let mut out = File::create_new(&target)?;
                    io::copy(&mut self.files.file(file).reader(), &mut out)?;
                    out.set_permissions(mode)?;
                }
                InnerNode::Symlink(link) => symlink(&link.link, &target)?,
                _ => {
                    return Err(io::Error::other(format!(
                        "{} in it",
                        node.fullpath.display()
                    )));
                }
            }
        }
        if found {
            Ok(())
        } else {
            Err(io::Error::other(format!("no {} in it", inside.display())))
        }
    }
}

/// How long a program of 64 bits is: its last part is the list of its sections.
fn end_of_program(file: &mut File) -> io::Result<u64> {
    let mut header = [0; 64];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut header)?;
    if header[..5] != *b"\x7fELF\x02" {
        return Err(io::Error::other("not a program for this computer"));
    }
    // The program's processor is this one's, or it would not start.
    if header[18..20] != machine().to_le_bytes() {
        return Err(io::Error::other("it is for another processor"));
    }
    let short = |at: usize| u64::from(u16::from_le_bytes([header[at], header[at + 1]]));
    let sections = u64::from_le_bytes(header[40..48].try_into().expect("eight bytes"));
    Ok(sections + short(58) * short(60))
}

/// This computer's processor, as programs name it.
fn machine() -> u16 {
    if cfg!(target_arch = "aarch64") {
        183
    } else {
        62
    }
}

/// AppImages with little in them.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use std::io::{Cursor, Write};

    use backhand::{FilesystemCompressor, FilesystemWriter, NodeHeader, compression::Compressor};

    use super::*;

    /// A program of nothing but a header that says it has two sections, and after it
    /// a squashfs with a file `name` in hideCore's folder.
    pub fn appimage(folder: &Path, name: &str, version: &str) -> PathBuf {
        let mut program = vec![0; 64 + 2 * 64];
        program[..5].copy_from_slice(b"\x7fELF\x02");
        program[18..20].copy_from_slice(&machine().to_le_bytes());
        program[40] = 64;
        program[58] = 64;
        program[60] = 2;
        let header = |mode| NodeHeader::new(mode, 0, 0, 0);
        let mut files = FilesystemWriter::default();
        files.set_compressor(FilesystemCompressor::new(Compressor::Gzip, None).unwrap());
        for path in ["usr", "usr/lib", "usr/lib/hidecore", "usr/share"] {
            files.push_dir(path, header(0o755)).unwrap();
        }
        let hidecore = "usr/lib/hidecore";
        let mut push = |what: Vec<u8>, path: String, mode| {
            files
                .push_file(Cursor::new(what), path, header(mode))
                .unwrap();
        };
        push(vec![7; 300_000], format!("{hidecore}/big"), 0o755);
        push(Vec::new(), format!("{hidecore}/none"), 0o644);
        push(name.into(), format!("{hidecore}/name"), 0o644);
        push(b"x".to_vec(), "usr/share/other".to_owned(), 0o644);
        let entry = format!("[Desktop Entry]\nName=hideCore\n{VERSION}{version}\n");
        push(entry.into_bytes(), ENTRY.to_owned(), 0o644);
        files
            .push_symlink("big", format!("{hidecore}/link"), header(0o777))
            .unwrap();
        let mut image = Cursor::new(Vec::new());
        files.write(&mut image).unwrap();
        let path = folder.join(format!("{name}.AppImage"));
        let mut file = File::create(&path).unwrap();
        file.write_all(&program).unwrap();
        file.write_all(image.get_ref()).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o755))
            .unwrap();
        path
    }
}

#[cfg(test)]
mod tests {
    use super::testing::appimage;
    use super::*;

    #[test]
    fn a_folder_comes_out_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let image = Image::open(&appimage(folder.path(), "a", "1.2.3")).unwrap();
        assert_eq!(image.offset, 192);
        assert_eq!(image.version().unwrap(), "1.2.3");
        let to = folder.path().join("app");
        image.unpack("usr/lib/hidecore", &to).unwrap();
        let mode = |name| to.join(name).metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(fs::read(to.join("big")).unwrap(), vec![7; 300_000]);
        assert_eq!((mode("big"), mode("none")), (0o755, 0o644));
        assert_eq!(fs::read_link(to.join("link")).unwrap(), Path::new("big"));
        assert!(!to.join("other").exists());
        assert!(
            image
                .unpack("usr/lib/nothing", &folder.path().join("n"))
                .is_err()
        );
    }

    #[test]
    fn a_program_alone_is_no_appimage() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("b");
        let mut whole = fs::read(appimage(folder.path(), "a", "1.2.3")).unwrap();
        for wrong in [&whole[..192], b"#!/bin/sh\n"] {
            fs::write(&path, wrong).unwrap();
            assert!(Image::open(&path).is_err());
        }
        // Neither processor's.
        whole[18] = 3;
        fs::write(&path, whole).unwrap();
        assert!(Image::open(&path).is_err());
    }
}
