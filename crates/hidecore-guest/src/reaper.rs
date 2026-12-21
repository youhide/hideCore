//! Children and services, for a process that is PID 1: the VM's agent, or
//! the init of an environment.
//!
//! PID 1 inherits every orphan and must reap it, so one thread waits for
//! every child, and nothing else may wait. Code that starts a process does
//! it through [`Reaper::spawn`], which hands back where its exit will arrive.
//! Services are programs kept running: [`supervise`] restarts them with a
//! backoff until they are stopped.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitOptions, kill_process, wait};

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code, self.signal) {
            (Some(code), _) => write!(f, "exit code {code}"),
            (None, Some(signal)) => write!(f, "signal {signal}"),
            (None, None) => write!(f, "an unknown end"),
        }
    }
}

/// A process started through the reaper.
pub struct Spawned {
    pub pid: i32,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    /// Receives the exit once, when the process ends.
    pub exit: mpsc::Receiver<Exit>,
}

pub struct Reaper {
    waiting: Mutex<HashMap<i32, mpsc::Sender<Exit>>>,
    started: Condvar,
}

static REAPER: OnceLock<Reaper> = OnceLock::new();

/// The process's reaper, started on first use.
pub fn reaper() -> &'static Reaper {
    REAPER.get_or_init(|| {
        std::thread::Builder::new()
            .name("reaper".into())
            .spawn(reap)
            .expect("the reaper thread starts");
        Reaper {
            waiting: Mutex::default(),
            started: Condvar::new(),
        }
    })
}

fn reap() {
    let reaper = reaper();
    loop {
        match wait(WaitOptions::empty()) {
            Ok(Some((pid, status))) => {
                let exit = Exit {
                    code: status.exit_status(),
                    signal: status.terminating_signal(),
                };
                let sender = reaper
                    .waiting
                    .lock()
                    .expect("never poisoned")
                    .remove(&pid.as_raw_nonzero().get());
                if let Some(sender) = sender {
                    let _ = sender.send(exit);
                }
            }
            Ok(None) => {}
            // No children: sleep until one is started.
            Err(_) => {
                let waiting = reaper.waiting.lock().expect("never poisoned");
                let _ = reaper.started.wait_timeout(waiting, Duration::from_secs(1));
            }
        }
    }
}

impl Reaper {
    /// Starts `command`. Its exit arrives on [`Spawned::exit`]; nothing may
    /// wait for it otherwise.
    pub fn spawn(&self, command: &mut Command) -> io::Result<Spawned> {
        // Registered before the reaper can look the pid up: it takes the
        // same lock first.
        let mut waiting = self.waiting.lock().expect("never poisoned");
        let mut child = command.spawn()?;
        let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
        let (sender, exit) = mpsc::channel();
        waiting.insert(pid, sender);
        self.started.notify_all();
        Ok(Spawned {
            pid,
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            exit,
        })
    }

    /// Runs `command` to the end and collects what it printed.
    pub fn output(&self, command: &mut Command) -> io::Result<(Exit, String, String)> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut spawned = self.spawn(command)?;
        let stdout = spawned.stdout.take();
        let reader = std::thread::spawn(move || read_all(stdout));
        let stderr = read_all(spawned.stderr.take());
        let stdout = reader.join().unwrap_or_default();
        let exit = spawned
            .exit
            .recv()
            .map_err(|_| io::Error::other("the reaper stopped"))?;
        Ok((exit, stdout, stderr))
    }
}

fn read_all(pipe: Option<impl Read>) -> String {
    let mut text = String::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_string(&mut text);
    }
    text
}

/// Sends `signal` to a process, ignoring one that is already gone.
pub fn signal(pid: i32, signal: Signal) {
    if let Some(pid) = Pid::from_raw(pid) {
        let _ = kill_process(pid, signal);
    }
}

/// A program kept running by [`supervise`].
pub struct Service {
    name: String,
    pid: Arc<AtomicI32>,
    stopping: Arc<AtomicBool>,
    stopped: mpsc::Receiver<()>,
}

/// Starts a program made by `make` and restarts it whenever it ends, after a
/// backoff that grows from 100 ms to 10 s and starts over once it has run
/// for a minute.
pub fn supervise(name: &str, make: impl Fn() -> Command + Send + 'static) -> Service {
    let pid = Arc::new(AtomicI32::new(0));
    let stopping = Arc::new(AtomicBool::new(false));
    let (done, stopped) = mpsc::channel();
    let service = Service {
        name: name.to_owned(),
        pid: pid.clone(),
        stopping: stopping.clone(),
        stopped,
    };
    let name = name.to_owned();
    std::thread::spawn(move || {
        let mut delay = Duration::from_millis(100);
        while !stopping.load(Ordering::SeqCst) {
            let started = Instant::now();
            match reaper().spawn(&mut make()) {
                Ok(spawned) => {
                    pid.store(spawned.pid, Ordering::SeqCst);
                    let exit = spawned.exit.recv();
                    pid.store(0, Ordering::SeqCst);
                    if stopping.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(exit) = exit {
                        log!("{name} ended ({exit}); starting it again in {delay:?}");
                    }
                }
                Err(error) => log!("{name} does not start: {error}"),
            }
            if started.elapsed() > Duration::from_secs(60) {
                delay = Duration::from_millis(100);
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
        let _ = done.send(());
    });
    service
}

impl Service {
    /// The running process, if any.
    pub fn pid(&self) -> Option<i32> {
        Some(self.pid.load(Ordering::SeqCst)).filter(|&pid| pid != 0)
    }

    /// Asks the program to end (SIGTERM), and kills it after `grace`.
    pub fn stop(&self, grace: Duration) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(pid) = self.pid() {
            signal(pid, Signal::TERM);
        }
        if self.stopped.recv_timeout(grace).is_err() {
            if let Some(pid) = self.pid() {
                log!("{} did not stop in {grace:?}: killing it", self.name);
                signal(pid, Signal::KILL);
            }
            let _ = self.stopped.recv_timeout(Duration::from_secs(5));
        }
    }
}
