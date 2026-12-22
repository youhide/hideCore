//! What an AppImage of hideCore begins with (ADR 0029): this program, and after
//! it a squashfs with hideCore's folder.
//!
//! The usual one mounts that for as long as the window is open. hideCore's
//! daemon outlives the window, systemd and AppArmor name programs by their paths,
//! and FUSE is not on every computer. So hideCore is copied to
//! `~/.hidecore/app` when it is not there yet, or another version is, and runs
//! from there.
//!
//! ```text
//! hideCore.AppImage                   opens the app
//! hideCore.AppImage status            hidecore status
//! hideCore.AppImage --appimage-extract   ./squashfs-root, as with any other
//! ```

#[cfg(target_os = "linux")]
mod image;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match run::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hideCore: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("AppImages are for Linux");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod run {
    use std::fs::{self, DirBuilder};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;
    use std::time::UNIX_EPOCH;

    use hidecore_core::data;
    use hidecore_core::paths::Paths;

    use crate::image::Image;

    /// Where hideCore is in the image.
    const INSIDE: &str = "usr/lib/hidecore";
    /// Says which image the copy is of.
    const FROM: &str = ".image";

    pub fn run() -> io::Result<()> {
        let file = std::env::current_exe()?;
        let arguments: Vec<_> = std::env::args_os().skip(1).collect();
        match arguments.first().and_then(|first| first.to_str()) {
            Some("--appimage-offset") => {
                println!("{}", Image::open(&file)?.offset);
                return Ok(());
            }
            Some("--appimage-extract") => {
                return Image::open(&file)?.unpack("", Path::new("squashfs-root"));
            }
            _ => {}
        }
        let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
        // An older one leaves the newer alone.
        data::check(&paths.data_dir)?;
        let app = paths.data_dir.join("app");
        install(&file, &app)?;
        link(&app, &paths.data_dir.join("bin"))?;
        let mut command = if arguments.is_empty() {
            Command::new(app.join("bin/hidecore-ui"))
        } else {
            Command::new(app.join("bin/hidecore"))
        };
        Err(command.args(arguments).exec())
    }

    /// Copies hideCore out of the image `file` to `app`, unless that is of the same
    /// one. What runs from there runs on from the files it has open.
    fn install(file: &Path, app: &Path) -> io::Result<()> {
        let about = file.metadata()?;
        let changed = about.modified()?.duration_since(UNIX_EPOCH);
        let version = env!("CARGO_PKG_VERSION");
        let changed = changed.map_or(0, |since| since.as_nanos());
        let from = format!("{version} {} {changed}\n", about.len());
        if fs::read_to_string(app.join(FROM)).is_ok_and(|have| have == from) {
            return Ok(());
        }
        let folder = app.parent().expect("in the data folder");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        // Whole or not at all.
        let (new, old) = (folder.join("app.new"), folder.join("app.old"));
        for left in [&new, &old] {
            remove(left)?;
        }
        Image::open(file)?.unpack(INSIDE, &new)?;
        fs::write(new.join(FROM), from)?;
        match fs::rename(app, &old) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        fs::rename(&new, app)?;
        remove(&old)
    }

    fn remove(folder: &Path) -> io::Result<()> {
        match fs::remove_dir_all(folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Puts `hidecore` beside the `docker` that comes along, for a terminal.
    fn link(app: &Path, bin: &Path) -> io::Result<()> {
        let (link, program) = (bin.join("hidecore"), app.join("bin/hidecore"));
        if fs::read_link(&link).is_ok_and(|have| have == program) {
            return Ok(());
        }
        fs::create_dir_all(bin)?;
        match fs::remove_file(&link) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        symlink(program, link)
    }
}
