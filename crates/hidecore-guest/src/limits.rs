//! How many files a process may have open. The kernel gives its first one 1024, and lets
//! nothing go over 4096: too few for the agent, which has two for each connection from
//! the host, and for databases in containers.

use std::io;

use rustix::process::{Resource, Rlimit, setrlimit};

/// The most that a program may ask for: what systemd gives, and with it most systems
/// that Docker runs on.
const MOST: u64 = 524_288;

/// What a program has without asking. Not more: some close every file they could have,
/// one by one, and `select` knows no higher number.
const USUAL: u64 = 1024;

/// For the agent: as many as there can be.
pub fn of_the_agent() {
    set(MOST);
}

/// For what runs in the environments and the machines.
pub fn of_programs() {
    set(USUAL);
}

fn set(current: u64) {
    let limit = Rlimit {
        current: Some(current),
        maximum: Some(MOST),
    };
    if let Err(error) = setrlimit(Resource::Nofile, limit) {
        log!("the limit on open files: {}", io::Error::from(error));
    }
}
