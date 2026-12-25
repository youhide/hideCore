//! An `ssh` that runs, with what it starts for the way.

use std::io;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use hidecore_platform::windows::Job;

/// Ends with this.
pub struct Program {
    child: Mutex<Child>,
    #[cfg(windows)]
    all: Job,
}

/// What it reads, and what it says.
pub struct Ends {
    pub input: ChildStdin,
    pub output: ChildStdout,
    pub errors: ChildStderr,
}

impl Program {
    pub fn start(command: &mut Command) -> io::Result<(Self, Ends)> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        let mut child = {
            use std::os::unix::process::CommandExt;
            command.process_group(0).spawn()?
        };
        #[cfg(windows)]
        let (mut child, all) = Job::start(command)?;
        let ends = Ends {
            input: child.stdin.take().expect("piped"),
            output: child.stdout.take().expect("piped"),
            errors: child.stderr.take().expect("piped"),
        };
        let program = Self {
            child: Mutex::new(child),
            #[cfg(windows)]
            all,
        };
        Ok((program, ends))
    }

    pub fn has_ended(&self) -> bool {
        let mut child = self.child.lock().expect("never poisoned");
        !matches!(child.try_wait(), Ok(None))
    }

    /// Whether it ended by itself within `patience`.
    pub fn ends_within(&self, patience: Duration) -> bool {
        let until = Instant::now() + patience;
        loop {
            if self.has_ended() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn end(&self) {
        let mut child = self.child.lock().expect("never poisoned");
        // One that was waited for has given its number back.
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        {
            let group = rustix::process::Pid::from_child(&child);
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        #[cfg(windows)]
        let _ = self.all.end();
        let _ = child.wait();
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.end();
    }
}
