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
    use std::fs;
    use std::io;
    use std::os::unix::fs::symlink;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use hidecore_appimage::copy;
    use hidecore_appimage::image::Image;
    use hidecore_core::data;
    use hidecore_core::paths::Paths;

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
        copy::install(&file, &app)?;
        link(&app, &paths.data_dir.join("bin"))?;
        let mut command = if arguments.is_empty() {
            Command::new(app.join("bin/hidecore-ui"))
        } else {
            Command::new(app.join("bin/hidecore"))
        };
        Err(command.args(arguments).exec())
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
