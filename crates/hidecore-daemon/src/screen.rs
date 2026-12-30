//! Windows of Linux programs on a Mac (ADR 0040, 5): has the guest take programs that want windows,
//! and starts the program that shows them when the first one comes.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use hidecore_core::desktop::{NoWindows, Windows};
use hidecore_core::guest::{AGENT_PORT, HostMessage, STREAM_PORT, StreamTarget};
use rustix::process::{Pid, Signal};
use tokio::sync::oneshot;

use crate::agent::Agent;
use crate::engine::{Backend, Engine};
use crate::ports;

/// How long that program may take to end after its stream did.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// Starts the program that shows windows, with its end of the stream.
type Start = fn(OwnedFd) -> io::Result<Child>;

/// Where that program is: in an app inside of hideCore's.
fn program() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let here = exe.parent().unwrap_or(Path::new("/"));
    let inside = here.join("../Helpers/Linux Programs.app/Contents/MacOS/hidecore-screen");
    // Of a build that is in no app, beside this one.
    Ok(inside
        .canonicalize()
        .unwrap_or_else(|_| here.join("hidecore-screen")))
}

/// An app of its own inside of hideCore's: it has the windows, and its place in the Dock while there
/// are some.
pub fn start(stream: OwnedFd) -> io::Result<Child> {
    let mut command = Command::new(program()?);
    // launchd ends what is in the daemon's own group together with it.
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command.stdin(stream).spawn()
}

/// For as long as the daemon runs. The guest is not started for it.
pub async fn keep<B: Backend>(engine: Arc<Engine<B>>, start: Start) {
    let mut windows = engine.windows();
    // Once for each start of the guest.
    let mut told = false;
    // Whom somebody was already started for.
    let mut shown = None;
    loop {
        let now = windows.borrow_and_update().clone();
        match now {
            Some(Windows {
                on: true, waits, ..
            }) => {
                told = false;
                if waits.is_some() && waits != shown {
                    let engine = engine.clone();
                    tokio::spawn(async move {
                        if let Err(error) = show(&engine, start).await {
                            log!("windows of Linux programs: {error}");
                        }
                    });
                }
                shown = waits.or(shown);
            }
            // It just started.
            Some(_) if !told => {
                (told, shown) = (true, None);
                let failed = turn_on(&engine).await.err();
                if let Some(error) = &failed {
                    log!("windows of Linux programs: {error}");
                }
                engine.note_no_windows(failed.map(|error| NoWindows::Failed {
                    error: error.to_string(),
                }));
            }
            Some(_) => {}
            None => (told, shown) = (false, None),
        }
        if windows.changed().await.is_err() {
            return;
        }
    }
}

async fn turn_on<B: Backend>(engine: &Engine<B>) -> io::Result<()> {
    let Some(stream) = engine.connect_running(AGENT_PORT).await? else {
        return Ok(());
    };
    let mut agent = Agent::greet(stream).await?;
    agent.ask(&HostMessage::SetWindows { on: true }).await?;
    Ok(())
}

/// Has the program show windows until it or the guest ends that. Whoever ends first, the other hears
/// of it at once: the programs' windows are gone, or nobody has to show any.
async fn show<B: Backend>(engine: &Engine<B>, start: Start) -> io::Result<()> {
    let Some(guest) = engine.connect_running(STREAM_PORT).await? else {
        return Ok(());
    };
    let tunnel = ports::ask_for(guest, StreamTarget::Desktop)
        .await?
        .map_err(io::Error::other)?;
    let (ours, its) = UnixStream::pair()?;
    ours.set_nonblocking(true)?;
    let ours = tokio::net::UnixStream::from_std(ours)?;
    let mut program = start(its.into())?;
    let pid = Pid::from_child(&program);
    let (tell, mut ended) = oneshot::channel();
    std::thread::spawn(move || tell.send(program.wait()));
    let status = tokio::select! {
        ended = &mut ended => ended,
        carried = hidecore_stream::relay(ours, tunnel) => {
            // It ends with its stream.
            let Ok(ended) = tokio::time::timeout(LAST_WORDS, ended).await else {
                let _ = rustix::process::kill_process(pid, Signal::KILL);
                return Err(io::Error::other("the program that shows them did not end"));
            };
            ports::finished(carried)?;
            ended
        }
    };
    match status.map_err(io::Error::other)?? {
        status if status.success() => Ok(()),
        status => Err(io::Error::other(format!(
            "the program that shows them ended: {status}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::engine::tests::FakeBackend;

    /// Says something to the guest, which says it again, and ends when it heard it.
    fn one_that_talks(stream: OwnedFd) -> io::Result<Child> {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "echo hello >&0; read -r answer; [ \"$answer\" = hello ]",
        ]);
        command.stdin(stream).stdout(Stdio::null()).spawn()
    }

    fn one_that_fails(_: OwnedFd) -> io::Result<Child> {
        Command::new("/usr/bin/false").spawn()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_program_and_the_guest_talk_until_one_ends() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        // Not without the guest, which it does not start.
        show(&engine, one_that_fails).await.unwrap();
        engine.connect(AGENT_PORT).await.unwrap();
        let limit = Duration::from_secs(20);
        let shown = tokio::time::timeout(limit, show(&engine, one_that_talks)).await;
        shown.expect("it ends with the program").unwrap();
        let failed = show(&engine, one_that_fails).await.unwrap_err();
        assert!(failed.to_string().contains("exit status: 1"), "{failed}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_wait_starts_it_once() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        engine.connect(AGENT_PORT).await.unwrap();
        fn counted(stream: OwnedFd) -> io::Result<Child> {
            COUNT.fetch_add(1, Ordering::SeqCst);
            one_that_talks(stream)
        }
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        tokio::spawn(keep(engine.clone(), counted));
        let say = async |on, programs, waits| {
            engine.note_windows(Some(Windows {
                on,
                programs,
                waits,
            }));
            tokio::time::sleep(Duration::from_millis(200)).await;
            COUNT.load(Ordering::SeqCst)
        };
        assert_eq!(say(false, 0, None).await, 0);
        assert_eq!(say(true, 1, Some(1)).await, 1);
        // Another program of the same wait, and who showed them is there, or was quit.
        assert_eq!(say(true, 2, Some(1)).await, 1);
        assert_eq!(say(true, 2, None).await, 1);
        assert_eq!(say(true, 2, Some(1)).await, 1);
        assert_eq!(say(true, 3, Some(2)).await, 2);
        // The guest started again, and counts from the beginning.
        assert_eq!(say(false, 0, None).await, 2);
        assert_eq!(say(true, 1, Some(2)).await, 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_program_with_windows_is_use() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let on = |programs| {
            Some(Windows {
                on: true,
                programs,
                waits: None,
            })
        };
        engine.note_windows(on(0));
        assert!(engine.quiet_for().is_some());
        engine.note_windows(on(1));
        assert!(engine.quiet_for().is_none());
        tokio::time::sleep(Duration::from_millis(50)).await;
        engine.note_windows(on(0));
        let quiet = engine.quiet_for().unwrap();
        assert!(
            quiet < Duration::from_millis(50),
            "{quiet:?} since the last one ended"
        );
    }
}
