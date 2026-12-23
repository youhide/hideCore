//! What programs in a machine ask of the host (ADR 0023, 7), from the agent's
//! side.
//!
//! Each machine has a socket of its own, in a folder that only it sees, so the
//! agent knows who asks by the socket it came to. The kernel says besides whose
//! range of users the program is of: a socket that found its way to another
//! machine, or to a container, is of no use there. What a program says of itself
//! counts for nothing.
//!
//! The host fetches what was asked, and decides. It listens for nothing itself:
//! vsock would not tell it one machine from another.

use std::collections::HashMap;
use std::fs;
use std::io::{self, PipeWriter, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hidecore_core::asks::{Answer, Ask};
use hidecore_core::guest::AgentMessage;
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_guest::users::USER;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::net::sockopt::socket_peercred;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::Machines;
use super::session::Open;
use hidecore_guest::ids::Ids;

/// Where a machine has the folder with its socket.
pub const FOLDER: &str = "/run/hidecore/asks";

/// The programs that ask, all of them this binary, by what they are called.
pub const TOOLS: [&str; 3] = ["mac", "host-exec", "xdg-open"];

/// Where a machine has that binary.
pub const TOOL: &str = "/run/hidecore/bin/hidecore";

/// How long a program has to say what it wants, and the host to fetch it.
const PATIENCE: Duration = Duration::from_secs(10);

/// The longest a machine can ask for, with all arguments of a command.
const LONGEST: usize = 1 << 20;

/// How much a machine may ask for at once.
const MOST: usize = 32;

/// What waits for the host.
#[derive(Default)]
pub struct Asks {
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, Waiting>>,
    host: Mutex<Option<UnboundedSender<AgentMessage>>>,
}

/// A program that has asked.
pub struct Waiting {
    pub program: UnixStream,
    /// Whether it wants to go on after the answer.
    pub goes_on: bool,
    /// A command counts as a session: its machine does not go to sleep.
    _open: Option<Open>,
    _place: Place,
}

/// One of the [`MOST`], until it is dropped.
struct Place(Arc<AtomicUsize>);

impl Place {
    fn take(taken: &Arc<AtomicUsize>) -> Option<Self> {
        let more = |count| (count < MOST).then_some(count + 1);
        taken
            .try_update(Ordering::SeqCst, Ordering::SeqCst, more)
            .ok()
            .map(|_| Self(taken.clone()))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Asks {
    /// Tells the host of everything that is asked from now on.
    pub fn follow(&self) -> UnboundedReceiver<AgentMessage> {
        let (tell, told) = unbounded_channel();
        *self.host.lock().expect("never poisoned") = Some(tell);
        told
    }

    /// Hands one over to the host.
    pub fn take(&self, id: u64) -> Option<Waiting> {
        self.waiting.lock().expect("never poisoned").remove(&id)
    }

    /// Tells the host, and waits until it has fetched what was asked.
    fn tell(&self, machine: &str, ask: Ask, waiting: Waiting) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut all = self.waiting.lock().expect("never poisoned");
        all.insert(id, waiting);
        drop(all);
        let message = AgentMessage::Asked {
            id,
            machine: machine.to_owned(),
            ask,
        };
        let host = self.host.lock().expect("never poisoned");
        let told = host.as_ref().is_some_and(|host| host.send(message).is_ok());
        drop(host);
        let begin = Instant::now();
        while told && begin.elapsed() < PATIENCE {
            let all = self.waiting.lock().expect("never poisoned");
            if !all.contains_key(&id) {
                return;
            }
            drop(all);
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some(waiting) = self.take(id) {
            refuse(&waiting.program, "hideCore does not answer on the host");
        }
    }
}

fn refuse(mut program: &UnixStream, message: &str) {
    let answer = Answer::Refused {
        message: message.to_owned(),
    };
    if let Ok(frame) = encode(&answer) {
        let _ = program.write_all(&frame);
    }
}

/// Listens for the machine `name` in `folder`, until what is returned is dropped.
pub fn listen(
    machines: &Arc<Machines>,
    name: &str,
    ids: Ids,
    folder: &Path,
) -> io::Result<PipeWriter> {
    fs::create_dir_all(folder)?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755))?;
    let socket = folder.join("socket");
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666))?;
    let (over, until) = io::pipe()?;
    let (machines, name) = (machines.clone(), name.to_owned());
    std::thread::spawn(move || {
        let taken = Arc::new(AtomicUsize::new(0));
        loop {
            let mut either = [
                PollFd::new(&listener, PollFlags::IN),
                PollFd::new(&over, PollFlags::IN),
            ];
            if poll(&mut either, None).is_err() {
                continue;
            }
            // Its other end was dropped.
            if !either[1].revents().is_empty() {
                return;
            }
            let Ok((program, _)) = listener.accept() else {
                // Too many files are open: not at once again.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let Some(place) = Place::take(&taken) else {
                refuse(&program, "this machine asks for too much at once");
                continue;
            };
            let (machines, name) = (machines.clone(), name.clone());
            std::thread::spawn(move || {
                if let Err(error) = hear(&machines, &name, ids, program, place) {
                    log!("machine {name}: asking the host: {error}");
                }
            });
        }
    });
    Ok(until)
}

/// Takes what one program asks.
fn hear(
    machines: &Arc<Machines>,
    name: &str,
    ids: Ids,
    program: UnixStream,
    place: Place,
) -> io::Result<()> {
    if !is_of(&ids, socket_peercred(&program)?.uid.as_raw()) {
        refuse(&program, "only the machine's user and its root can ask");
        return Ok(());
    }
    program.set_read_timeout(Some(PATIENCE))?;
    let Some(ask) = read(&program)? else {
        return Ok(());
    };
    program.set_read_timeout(None)?;
    let goes_on = matches!(ask, Ask::Run { .. });
    let waiting = Waiting {
        program,
        goes_on,
        _open: goes_on.then(|| Open::new(machines, name)).transpose()?,
        _place: place,
    };
    machines.asks.tell(name, ask, waiting);
    Ok(())
}

/// Whether `user`, as the VM has it, is the user or the root of the machine with
/// those IDs. On Linux the user is the same in every machine that is given a
/// folder: there only the socket tells them apart. Its services are neither: one that was broken into has no
/// business on the host.
fn is_of(ids: &Ids, user: u32) -> bool {
    [0, USER].iter().any(|id| user == ids.outside(*id))
}

/// Reads what is asked. `None` if the program left first.
fn read(mut program: &UnixStream) -> io::Result<Option<Ask>> {
    let mut decoder = FrameDecoder::new();
    let mut buffer = vec![0; 16 << 10];
    let mut len = 0;
    loop {
        if let Some(ask) = decoder.next_message().map_err(io::Error::other)? {
            return Ok(Some(ask));
        }
        let read = program.read(&mut buffer)?;
        len += read;
        if read == 0 {
            return Ok(None);
        }
        if len > LONGEST {
            refuse(program, "that is too long");
            return Ok(None);
        }
        decoder.push(&buffer[..read]);
    }
}

/// Puts the programs on the path of the machine whose files are in `root`, unless
/// it has others of those names.
pub fn put_tools(root: &Path, ids: &Ids) -> io::Result<()> {
    let root = ids.files(root)?;
    for tool in TOOLS {
        let path = format!("/usr/local/bin/{tool}");
        // Ours leads to where nothing is before the machine runs.
        if !root.has(&path) {
            root.link(TOOL, &path)?;
        }
    }
    Ok(())
}

/// Whether anybody still listens on the other end of `program`, for a test.
#[cfg(test)]
fn answer(program: &UnixStream) -> Answer {
    let mut decoder = FrameDecoder::new();
    let mut buffer = [0; 4096];
    loop {
        if let Some(answer) = decoder.next_message().unwrap() {
            return answer;
        }
        let read = { program }.read(&mut buffer).unwrap();
        assert!(read > 0, "it closed without an answer");
        decoder.push(&buffer[..read]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_user_and_root() {
        for (given, boxed) in [(true, false), (false, true), (true, true)] {
            let ids = |number| Ids::of(number, given, boxed);
            for own in [0, USER] {
                assert!(is_of(&ids(3), ids(3).outside(own)));
                // Another machine's, and the VM's own: that is what a container has.
                let shared = given && boxed && own == USER;
                assert_eq!(is_of(&ids(3), ids(2).outside(own)), shared);
                assert_eq!(is_of(&ids(3), ids(4).outside(own)), shared);
                assert!(!is_of(&ids(3), USER));
                assert!(!is_of(&ids(0), USER));
            }
            // A service, and a container without root in the machine.
            for other in [1, 33, 65_534, USER + 1] {
                assert!(!is_of(&ids(3), ids(3).outside(other)));
            }
        }
    }

    #[test]
    fn who_is_not_of_the_machine_is_refused() {
        // This test's user is of no machine.
        let folder = tempfile::tempdir().unwrap();
        let machines = Arc::new(Machines::default());
        let mut told = machines.asks.follow();
        let ids = Ids::of(3, false, false);
        let until = listen(&machines, "dev", ids, folder.path()).unwrap();
        let mut program = UnixStream::connect(folder.path().join("socket")).unwrap();
        let ask = Ask::Open {
            address: "https://example.com".into(),
        };
        let _ = program.write_all(&encode(&ask).unwrap());
        let Answer::Refused { message } = answer(&program) else {
            panic!("it was not refused");
        };
        assert!(message.contains("only the machine's user"), "{message}");
        assert!(told.try_recv().is_err(), "the host heard of it");
        // Nobody listens any more once the machine is over.
        drop(until);
        let begin = Instant::now();
        while UnixStream::connect(folder.path().join("socket")).is_ok() {
            assert!(begin.elapsed() < PATIENCE);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_host_fetches_what_is_asked() {
        let asks = Asks::default();
        let ask = || Ask::Open {
            address: "https://example.com".into(),
        };
        let waiting = || {
            let (program, theirs) = UnixStream::pair().unwrap();
            let waiting = Waiting {
                program: theirs,
                goes_on: false,
                _open: None,
                _place: Place::take(&Arc::default()).unwrap(),
            };
            (program, waiting)
        };
        // Nobody is there to hear of it.
        let (program, first) = waiting();
        asks.tell("dev", ask(), first);
        assert!(matches!(answer(&program), Answer::Refused { .. }));

        let mut told = asks.follow();
        let (_program, second) = waiting();
        std::thread::scope(|scope| {
            scope.spawn(|| asks.tell("dev", ask(), second));
            let Some(AgentMessage::Asked { id, machine, .. }) = told.blocking_recv() else {
                panic!("nothing was told");
            };
            assert_eq!(machine, "dev");
            assert!(asks.take(id + 1).is_none());
            assert!(asks.take(id).is_some());
            assert!(asks.take(id).is_none(), "twice");
        });
    }

    #[test]
    fn a_machine_has_only_so_many() {
        let taken = Arc::new(AtomicUsize::new(0));
        let mut places: Vec<_> = (0..MOST).map(|_| Place::take(&taken).unwrap()).collect();
        assert!(Place::take(&taken).is_none());
        places.pop();
        assert!(Place::take(&taken).is_some());
    }

    #[test]
    fn tools_are_not_put_over_others() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("usr/local/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("mac"), "the user's own").unwrap();
        for _ in 0..2 {
            put_tools(root.path(), &Ids::of(0, false, false)).unwrap();
        }
        assert_eq!(
            fs::read_to_string(bin.join("mac")).unwrap(),
            "the user's own"
        );
        assert_eq!(
            fs::read_link(bin.join("xdg-open")).unwrap(),
            Path::new(TOOL)
        );
    }
}
