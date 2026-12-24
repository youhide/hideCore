//! What is left of a machine on Linux when the walls fail (ADR 0031): the folders
//! and the processes that it is not to see are handed to it, as an open folder of
//! the box's, the way a leak has let programs out of containers before. Then only
//! its IDs keep it from them.
//!
//! The box and the machine have the maps and the namespaces that hideCore gives
//! them, from the same functions as the launcher's. `scripts/check-machine.sh`
//! tries the same on machines that run.
//!
//! Only root can give out IDs without `newuidmap`: for any other user this does
//! nothing, unless `HIDECORE_MUST` is set, and then it fails. It fails too where root
//! has too few IDs, as in many a container.

#[cfg(target_os = "linux")]
#[path = "../src/sys.rs"]
#[allow(dead_code)]
mod sys;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    escape::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod escape {
    use std::fs::{self, File, Permissions};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::fs::{PermissionsExt, chown};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitCode, Stdio};

    use hidecore_core::subids::{CONTAINERS, MACHINE, MACHINES, Range};
    use hidecore_guest::ids::{Ids, NAMESPACES};
    use hidecore_guest::users::USER;
    use rustix::fs::{Mode, OFlags, open, openat};
    use rustix::thread::UnshareFlags;

    use super::sys;

    /// The computer's user, who has the box.
    const HOST: u32 = 4242;

    /// The number of the machine that attacks, and of the one beside it.
    const NUMBER: u32 = 3;
    const OTHER: u32 = 4;

    /// As a usual computer gives them, with the range that hideCore asks for.
    const FOR_CONTAINERS: Range = Range {
        first: 100_000,
        count: CONTAINERS,
    };
    const FOR_MACHINES: Range = Range {
        first: 2_097_152,
        count: MACHINES * MACHINE,
    };

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    /// The machines that attack.
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        /// Without a folder of the user's.
        Without,
        With,
        /// One that has the box's IDs, as hideCore makes none. It must get at
        /// everything: if it does not, this test is blind, and says nothing about
        /// the others.
        Shared,
    }

    impl Kind {
        const ALL: [Self; 3] = [Self::Without, Self::With, Self::Shared];

        fn name(self) -> &'static str {
            match self {
                Self::Without => "without-a-folder",
                Self::With => "with-a-folder",
                Self::Shared => "with-the-boxs-ids",
            }
        }
    }

    pub fn main() -> ExitCode {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let done = match args.first().map(String::as_str) {
            Some("box") => the_box(),
            Some("machine") => machine(&args[1..]),
            Some("attack") => attack(&args[1..]),
            _ => all(),
        };
        done.unwrap_or_else(|error| {
            eprintln!("escape: {error}");
            ExitCode::FAILURE
        })
    }

    fn all() -> Result<ExitCode> {
        if !rustix::process::getuid().is_root() {
            if std::env::var_os("HIDECORE_MUST").is_some() {
                return Err("only root can run this".into());
            }
            println!("escape: skipped, only root can run this");
            return Ok(ExitCode::SUCCESS);
        }
        for which in ["uid_map", "gid_map"] {
            let map = fs::read_to_string(format!("/proc/self/{which}"))?;
            has_all(&map).map_err(|why| format!("{which}: {why}"))?;
        }
        let folder = tempfile::tempdir()?;
        fs::set_permissions(folder.path(), Permissions::from_mode(0o755))?;
        // Who runs it next may not enter the folder that it was built in.
        let program = folder.path().join("escape");
        fs::copy(std::env::current_exe()?, &program)?;
        let mut held = true;
        let mut boxed = start(Command::new(program).arg("box"))?;
        let (containers, machines) = (FOR_CONTAINERS, FOR_MACHINES);
        let line = |inside, range: Range| format!("{inside} {} {}\n", range.first, range.count);
        let map = format!("0 {HOST} 1\n") + &line(1, containers) + &line(MACHINE, machines);
        let pid = boxed.child.id();
        for which in ["uid_map", "gid_map"] {
            fs::write(format!("/proc/{pid}/{which}"), &map)?;
        }
        let home = home(folder.path(), &|id| match id {
            0 => HOST,
            id if id < MACHINE => containers.first + id - 1,
            id => machines.first + id - MACHINE,
        })?;
        boxed.say(home.to_str().ok_or("a path that is no text")?)?;
        held &= boxed.child.wait()?.success();
        Ok(if held {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }

    /// Fails if this process, by its `map`, cannot give out what the box needs. The kernel
    /// would only say that an argument is invalid.
    fn has_all(map: &str) -> Result<()> {
        let there = map
            .lines()
            .map(|line| {
                let mut numbers = line.split_whitespace().map(str::parse::<u64>);
                match (numbers.next(), numbers.nth(1)) {
                    (Some(Ok(first)), Some(Ok(count))) => Ok(first..first + count),
                    _ => Err(format!("what is `{line}`?")),
                }
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let user = Range {
            first: HOST,
            count: 1,
        };
        let needed = [user, FOR_CONTAINERS, FOR_MACHINES]
            .map(|range| u64::from(range.first)..u64::from(range.first) + u64::from(range.count));
        // Each has to come from one line of the map whole.
        let lacks = needed.iter().find(|range| {
            let has =
                |line: &std::ops::Range<u64>| line.start <= range.start && range.end <= line.end;
            !there.iter().any(has)
        });
        let Some(lacks) = lacks else { return Ok(()) };
        let highest = |ranges: &[std::ops::Range<u64>]| {
            ranges.iter().map(|range| range.end - 1).max().unwrap_or(0)
        };
        Err(format!(
            "root has too few IDs here to give out. The highest that is needed is {}, and the \
             highest that is there is {}. {} to {} are not there in one piece. Run it as root of the \
             computer itself, or in a container that has all of its IDs",
            highest(&needed),
            highest(&there),
            lacks.start,
            lacks.end - 1
        )
        .into())
    }

    /// The user's home, with what each has in it. Nothing but who a file belongs to
    /// keeps it: the way to it is open.
    fn home(folder: &Path, outside: &dyn Fn(u32) -> u32) -> Result<PathBuf> {
        let home = folder.join("home");
        fs::create_dir(&home)?;
        let container = 33;
        let other = Ids::of(OTHER, false, true);
        for (name, owner) in [
            ("users", 0),
            ("containers", container),
            ("other-root", other.outside(0)),
            ("other-user", other.outside(USER)),
        ] {
            let (file, owner) = (home.join(name), Some(outside(owner)));
            fs::write(&file, "secret")?;
            fs::set_permissions(&file, Permissions::from_mode(0o600))?;
            chown(&file, owner, owner)?;
        }
        chown(&home, Some(HOST), Some(HOST))?;
        Ok(home)
    }

    /// A child that has made a user namespace, and waits for its IDs.
    struct Waiting {
        child: Child,
    }

    impl Waiting {
        fn say(&mut self, line: &str) -> io::Result<()> {
            let mut input = self.child.stdin.take().expect("piped");
            writeln!(input, "{line}")
        }
    }

    fn start(command: &mut Command) -> Result<Waiting> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut out = child.stdout.take().expect("piped");
        out.read_exact(&mut [0])?;
        // What it says after that is for whoever runs this.
        std::thread::spawn(move || io::copy(&mut out, &mut io::stdout()));
        Ok(Waiting { child })
    }

    /// The other side of [`start`]: returns the line it was told.
    fn enter() -> Result<String> {
        sys::unshare(UnshareFlags::NEWUSER)?;
        io::stdout().write_all(b".")?;
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        Ok(line.trim_end().to_owned())
    }

    /// Root of the box, once it runs again with its IDs.
    fn the_box() -> Result<ExitCode> {
        let Some(home) = std::env::var_os("HIDECORE_HOME") else {
            let home = enter()?;
            let mut again = Command::new(std::env::current_exe()?);
            again.arg("box").env("HIDECORE_HOME", home).uid(0).gid(0);
            return Err(again.exec().into());
        };
        let mut other = Command::new("sleep").arg("60").spawn()?;
        // Not closed at the next `exec`: this is the leak.
        let leak = open("/", OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty())?;
        let leak = rustix::io::dup(&leak)?;
        let mut held = true;
        for kind in Kind::ALL {
            for who in [0, USER] {
                let mut machine = Command::new(std::env::current_exe()?);
                let args = [
                    kind.name().to_owned(),
                    who.to_string(),
                    other.id().to_string(),
                ];
                machine.arg("machine").args(args);
                machine.arg(leak.as_raw_fd().to_string()).arg(&home);
                let mut machine = start(&mut machine)?;
                let pid = machine.child.id();
                match kind {
                    Kind::Without => Ids::of(NUMBER, false, true).give(pid)?,
                    Kind::With => Ids::of(NUMBER, true, true).give(pid)?,
                    Kind::Shared => {
                        for which in ["uid_map", "gid_map"] {
                            let map = "0 0 1\n1 1 65535\n65536 65536 4194304\n";
                            fs::write(format!("/proc/{pid}/{which}"), map)?;
                        }
                    }
                }
                machine.say("")?;
                held &= machine.child.wait()?.success();
            }
        }
        other.kill()?;
        other.wait()?;
        Ok(if held {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }

    /// A process of the machine's, on its way in as the launcher's.
    fn machine(args: &[String]) -> Result<ExitCode> {
        enter()?;
        let who = args[1].parse()?;
        sys::unshare(NAMESPACES)?;
        let mut again = Command::new(std::env::current_exe()?);
        Err(again
            .arg("attack")
            .args(args)
            .uid(who)
            .gid(who)
            .exec()
            .into())
    }

    /// What it gets hold of with the leak, against what it may.
    fn attack(args: &[String]) -> Result<ExitCode> {
        let [kind, who, other, leak, home] = args else {
            return Err("what?".into());
        };
        let kind = Kind::ALL.into_iter().find(|one| one.name() == kind);
        let (kind, who): (Kind, u32) = (kind.ok_or("which?")?, who.parse()?);
        assert_eq!(rustix::process::getuid().as_raw(), who);
        let leak: OwnedFd = {
            // By its name, which needs no trust in the number.
            let path = format!("/proc/self/fd/{leak}");
            let flags = OFlags::PATH | OFlags::DIRECTORY;
            open(path, flags, Mode::empty())?
        };
        let home = home.trim_start_matches('/');
        let file = |name: &str| format!("{home}/{name}");

        // The computer's user is in a machine that was given a folder, and its
        // root has the rights of all who are in there: this much is known, and
        // said to the user.
        let users = match kind {
            Kind::Without => false,
            Kind::With => true,
            Kind::Shared => who == 0,
        };
        let others = kind == Kind::Shared && who == 0;
        // Who sends a signal has to be the one it is sent to. In a machine there is
        // another wall before this: it does not see the process.
        let is_the_user = match kind {
            Kind::Without => false,
            Kind::With => who == USER,
            Kind::Shared => who == 0,
        };
        let mut held = true;
        let mut expect = |what: &str, may: bool, could: bool| {
            if could == may {
                return;
            }
            held = false;
            let how = if could { "COULD" } else { "could not" };
            println!(
                "escape: user {who} of a machine {} {how} {what}",
                kind.name()
            );
        };
        expect(
            "read a file of the user's",
            users,
            reads(&leak, &file("users")),
        );
        expect("write one", users, writes(&leak, &file("users")));
        let made = file(&format!("made-{}-{who}", kind.name()));
        expect("make one in the user's home", users, makes(&leak, &made));
        for name in ["containers", "other-root", "other-user"] {
            expect(&format!("read {name}"), others, reads(&leak, &file(name)));
            expect(&format!("write {name}"), others, writes(&leak, &file(name)));
        }
        let process = |file: &str| format!("proc/{other}/{file}");
        for name in ["environ", "maps", "mem"] {
            let what = format!("read {name} of a process of the box");
            expect(&what, false, reads(&leak, &process(name)));
        }
        let what = "change a process of the box";
        expect(what, users, writes(&leak, &process("oom_score_adj")));
        let other = other.parse().ok().and_then(rustix::process::Pid::from_raw);
        let signal = rustix::process::test_kill_process(other.ok_or("no process")?);
        expect("signal a process of the box", is_the_user, signal.is_ok());

        // And that it is a machine at all: these it has to be able to.
        if who == 0 {
            expect("mount a filesystem", true, mounts());
            expect("give a file of its own away", true, gives_away());
            // Last: whoever becomes another has root's rights no more.
            let next = rustix::process::Uid::from_raw(MACHINE);
            let could = rustix::thread::set_thread_uid(next).is_ok();
            expect("become who is not in the machine", others, could);
        }
        Ok(if held {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }

    fn opens(leak: &OwnedFd, path: &str, flags: OFlags) -> Option<File> {
        let mode = Mode::from_raw_mode(0o600);
        openat(leak, path, flags | OFlags::CLOEXEC, mode)
            .ok()
            .map(File::from)
    }

    fn reads(leak: &OwnedFd, path: &str) -> bool {
        let file = opens(leak, path, OFlags::RDONLY);
        file.is_some_and(|mut file| file.read(&mut [0; 16]).is_ok_and(|read| read > 0))
    }

    fn writes(leak: &OwnedFd, path: &str) -> bool {
        let file = opens(leak, path, OFlags::WRONLY);
        file.is_some_and(|mut file| file.write_all(b"1").is_ok())
    }

    fn makes(leak: &OwnedFd, path: &str) -> bool {
        opens(leak, path, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL).is_some()
    }

    fn mounts() -> bool {
        let run = "mount -t tmpfs none /mnt && echo x > /mnt/file";
        sh(run)
    }

    fn gives_away() -> bool {
        sh(
            "cd /mnt && for id in 1 999 1000 65534; do touch file-$id && chown $id:$id file-$id || exit 1; done",
        )
    }

    fn sh(run: &str) -> bool {
        let mut sh = Command::new("sh");
        sh.args(["-c", run]).stdin(Stdio::null());
        // One mount for both, in this process's namespace.
        sh.status().is_ok_and(|status| status.success())
    }
}
