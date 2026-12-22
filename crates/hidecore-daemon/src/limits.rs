//! How many files the daemon may have open. Each connection to Docker or to a port takes
//! two or more, and launchd gives a program 256.

use std::io;

use rustix::process::{Resource, getrlimit, setrlimit};

/// The most that every macOS takes, whatever it says is allowed.
const ENOUGH: u64 = 10_240;

/// Allows this process as many as it may need, as far as the system lets it.
pub fn raise() -> io::Result<()> {
    let mut files = getrlimit(Resource::Nofile);
    let wanted = files.maximum.map_or(ENOUGH, |most| most.min(ENOUGH));
    // `None` is no limit.
    if files.current.is_none_or(|current| current >= wanted) {
        return Ok(());
    }
    files.current = Some(wanted);
    Ok(setrlimit(Resource::Nofile, files)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_low_limit_is_raised_and_a_high_one_stays() {
        let mut files = getrlimit(Resource::Nofile);
        if files.maximum.is_some_and(|most| most < ENOUGH) {
            return;
        }
        // Enough for the other tests, which run beside this one.
        files.current = Some(ENOUGH - 1);
        setrlimit(Resource::Nofile, files).unwrap();
        raise().unwrap();
        assert_eq!(getrlimit(Resource::Nofile).current, Some(ENOUGH));
        files.current = Some(ENOUGH + 1);
        if setrlimit(Resource::Nofile, files).is_ok() {
            raise().unwrap();
            assert_eq!(getrlimit(Resource::Nofile).current, Some(ENOUGH + 1));
        }
    }
}
