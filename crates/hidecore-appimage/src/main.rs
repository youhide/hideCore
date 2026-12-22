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
mod screen;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match run::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hideCore: {error}");
            // Opened from the desktop, it has no terminal that somebody reads.
            if std::env::args_os().len() < 2 {
                screen::say(&error.to_string());
            }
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
            let program = app.join("bin/hidecore-ui");
            check(&program)?;
            Command::new(program)
        } else {
            Command::new(app.join("bin/hidecore"))
        };
        Err(command.args(arguments).exec())
    }

    /// Fails with the libraries that the app needs and this computer does not have:
    /// the packages ask for them, and a file cannot. The app itself could not say it,
    /// since it does not begin without them.
    fn check(program: &Path) -> io::Result<()> {
        // The loader then lists what it would load, and loads nothing: `ldd` is this.
        let asked = Command::new(program)
            .env("LD_TRACE_LOADED_OBJECTS", "1")
            .output()?;
        let list = String::from_utf8_lossy(&asked.stdout);
        let missing = missing(&list);
        if missing.is_empty() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "this computer lacks what the window needs: {}. How to add it is under \"What Linux \
             needs\" in https://youhide.github.io/hideCore/guide/install.html",
            missing.join(", ")
        )))
    }

    /// The libraries in the loader's list that it did not find.
    fn missing(list: &str) -> Vec<&str> {
        list.lines()
            .filter_map(|line| line.trim().strip_suffix(" => not found"))
            .collect()
    }

    #[test]
    fn what_the_loader_does_not_find() {
        let list = "\tlinux-vdso.so.1 (0x00007ffd1a5f2000)\n\
                    \tlibxcb.so.1 => not found\n\
                    \tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f1c2a000000)\n\
                    \tlibxkbcommon-x11.so.0 => not found\n";
        assert_eq!(missing(list), ["libxcb.so.1", "libxkbcommon-x11.so.0"]);
        assert!(check(&std::env::current_exe().unwrap()).is_ok());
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
