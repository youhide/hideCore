//! The way from QEMU to this computer's sound.

use std::io;
use std::path::Path;
use std::process::Command;

/// The driver to take: the first that both QEMU and the user's session have. QEMU does not start
/// with one that finds nobody at the other end, so there is `none` as well.
pub fn driver(program: &Path) -> io::Result<&'static str> {
    let known = Command::new(program).args(["-audiodev", "help"]).output()?;
    let known = String::from_utf8_lossy(&known.stdout).into_owned();
    let run = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
    Ok(choose(&known, Path::new(&run)))
}

fn choose(known: &str, run: &Path) -> &'static str {
    let ways = [("pipewire", "pipewire-0"), ("pa", "pulse/native")];
    let found = ways.iter().find(|(driver, socket)| {
        known.lines().any(|line| line.trim() == *driver) && run.join(socket).exists()
    });
    found.map_or("none", |(driver, _)| driver)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_that_is_there() {
        let run = tempfile::tempdir().unwrap();
        let both = "Available audio drivers:\nnone\nalsa\npa\npipewire\n";
        assert_eq!(choose(both, run.path()), "none");
        std::fs::create_dir(run.path().join("pulse")).unwrap();
        std::fs::write(run.path().join("pulse/native"), "").unwrap();
        assert_eq!(choose(both, run.path()), "pa");
        std::fs::write(run.path().join("pipewire-0"), "").unwrap();
        assert_eq!(choose(both, run.path()), "pipewire");
        assert_eq!(choose("none\npa\n", run.path()), "pa");
        assert_eq!(choose("none\n", run.path()), "none");
    }
}
