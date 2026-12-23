//! What tells a start at login from one that was asked for (ADR 0035): a note that the
//! daemon was asked for, or runs already, since the user logged in. The one who asks
//! writes it, and a daemon that ends as it should takes it away, as at the end of a
//! login. After a crash it is there still: the next daemon goes on for the one before.

use std::fs;
use std::io;
use std::path::Path;

const NOTE: &str = "asked";

/// Notes that the daemon is asked for.
pub fn ask(run_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(run_dir)?;
    fs::write(run_dir.join(NOTE), "")
}

pub fn is_asked(run_dir: &Path) -> bool {
    run_dir.join(NOTE).exists()
}

/// Notes that the daemon ended as it should.
pub fn forget(run_dir: &Path) {
    let _ = fs::remove_file(run_dir.join(NOTE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_asked_for_until_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let run = folder.path().join("run");
        assert!(!is_asked(&run));
        forget(&run);
        ask(&run).unwrap();
        ask(&run).unwrap();
        assert!(is_asked(&run));
        forget(&run);
        assert!(!is_asked(&run));
    }
}
