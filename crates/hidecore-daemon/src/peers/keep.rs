//! Where this computer's key is kept, and what tells this computer from a copy of it
//! (ADR 0045, 7). The system's own keeping of it comes from a crate of its own.

use std::io;
#[cfg(test)]
use std::sync::Arc;

use hidecore_core::paths::Paths;
use hidecore_peers::pairs::Keeper;

/// What keeps the key.
pub fn keeper(_paths: &Paths) -> io::Result<std::sync::Arc<dyn Keeper>> {
    #[cfg(test)]
    {
        Ok(Arc::new(hidecore_peers::pairs::Forgetful::default()))
    }
    #[cfg(not(test))]
    {
        Err(not_yet())
    }
}

/// Which computer this is.
pub fn computer() -> io::Result<String> {
    if cfg!(test) {
        Ok("this computer".into())
    } else {
        Err(not_yet())
    }
}

fn not_yet() -> io::Error {
    io::Error::other("keeping this computer's key is not there yet")
}
