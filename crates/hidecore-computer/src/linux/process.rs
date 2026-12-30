//! A program that this one started, held by more than its number: once somebody has waited for
//! it, the kernel may give the number to any other.

use std::io;
use std::os::fd::OwnedFd;
use std::process::Child;

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

pub struct Process(OwnedFd);

impl Process {
    /// It has to be asked for before anybody waits for the child.
    pub fn of(child: &mut Child) -> io::Result<Self> {
        match pidfd_open(Pid::from_child(child), PidfdFlags::empty()) {
            Ok(process) => Ok(Self(process)),
            Err(error) => {
                // Nobody could end it later.
                let _ = child.kill();
                let _ = child.wait();
                Err(error.into())
            }
        }
    }

    /// Ends it at once. Nothing happens if it has ended.
    pub fn kill(&self) {
        let _ = pidfd_send_signal(&self.0, Signal::KILL);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    use rustix::io::Errno;

    use super::*;

    #[test]
    fn one_that_runs_is_ended_and_one_that_was_waited_for_is_nobody() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let process = Process::of(&mut child).unwrap();
        process.kill();
        assert_eq!(child.wait().unwrap().signal(), Some(9));
        let again = pidfd_send_signal(&process.0, Signal::KILL);
        assert_eq!(again, Err(Errno::SRCH));
    }
}
