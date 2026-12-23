//! The distribution, with a `wsl.exe` that only pretends: this same program, started with
//! [`PRETEND`] and a folder where it keeps what a WSL would know. So it runs on each
//! system, and says nothing about the real one.

use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hidecore_core::model::VmUsage;
use hidecore_core::wsl::{Answer, Ask, Folder, Place};
use hidecore_wsl::{Deletion, Distribution, Held, Package, Wsl};

const PRETEND: &str = "--pretend-to-be-wsl";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == PRETEND) {
        return pretend(Path::new(&args[1]), &args[2..]);
    }
    type Test = (&'static str, fn(&Computer));
    let tests: [Test; 12] = [
        ("the_first_start_imports_and_unpacks", first_start),
        ("the_next_start_only_holds", next_start),
        ("an_update_unpacks_the_new_system", update),
        ("somebody_elses_distribution_is_left_alone", somebody_elses),
        ("an_import_that_was_cut_short_is_made_again", cut_short),
        ("a_lost_distribution_keeps_its_disk", lost),
        ("what_is_missing_is_named", missing),
        ("why_it_does_not_start", complaints),
        ("it_is_asked_and_ends", asked),
        ("deleting", deleting),
        ("deleting_leaves_somebody_elses", deleting_somebody_elses),
        ("deleting_what_wsl_forgot", deleting_a_forgotten_one),
    ];
    let mut failed = 0;
    for (name, test) in tests {
        let computer = Computer::new();
        let ended = catch_unwind(AssertUnwindSafe(|| test(&computer)));
        println!(
            "test {name} ... {}",
            if ended.is_ok() { "ok" } else { "FAILED" }
        );
        failed += usize::from(ended.is_err());
    }
    ExitCode::from(u8::from(failed > 0))
}

/// What the pretended WSL does. What it knows are files in `state`.
fn pretend(state: &Path, args: &[String]) -> ExitCode {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let note = |line: &str| {
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(state.join("asked"));
        writeln!(file.unwrap(), "{line}").unwrap();
    };
    let list = || fs::read_to_string(state.join("distributions")).unwrap_or_default();
    let said = |name: &str| fs::read_to_string(state.join(name)).ok();
    match args[..] {
        ["--version"] => match said("version") {
            Some(version) => print!("{version}"),
            None => return ExitCode::FAILURE,
        },
        ["--status"] => return ExitCode::from(if said("old").is_some() { 255 } else { 50 }),
        ["--list", "--quiet"] => print!("{}", list()),
        ["--import", name, folder, file, "--version", "2"] => {
            note("import");
            fs::write(Path::new(folder).join("ext4.vhdx"), "").unwrap();
            if let Some(why) = said("cannot-import") {
                println!("{why}");
                return ExitCode::FAILURE;
            }
            assert_eq!(fs::read_to_string(file).unwrap(), "system");
            fs::write(state.join("distributions"), list() + name + "\r\n").unwrap();
            // As the real one may write it.
            fs::write(state.join("folder"), format!(r"\\?\{folder}")).unwrap();
        }
        ["--unregister", name] => {
            note("unregister");
            fs::write(state.join("distributions"), list().replace(name, "")).unwrap();
            fs::remove_file(state.join("folder")).unwrap();
        }
        [
            "--distribution",
            "hidecore",
            "--user",
            "root",
            "--cd",
            "/",
            "--exec",
            "/hidecore-launch",
            ref rest @ ..,
        ] => {
            if !list().contains("hidecore") {
                println!("There is no distribution with the supplied name.");
                return ExitCode::FAILURE;
            }
            return launcher(state, rest, note);
        }
        _ => panic!("not what WSL is asked: {args:?}"),
    }
    ExitCode::SUCCESS
}

/// The launcher in it.
fn launcher(state: &Path, args: &[&str], note: impl Fn(&str)) -> ExitCode {
    let (what, name) = (args[0], args[1]);
    if what == "install" {
        note("install");
        let mut all = Vec::new();
        io::stdin().read_to_end(&mut all).unwrap();
        let (length, rest) = all.split_at(8);
        let length = u64::from_be_bytes(length.try_into().unwrap());
        let (pasta, base) = rest.split_at(usize::try_from(length).unwrap());
        assert_eq!((pasta, &base[..4]), (&b"pasta"[..], &b"base"[..]));
        fs::write(state.join(name), "").unwrap();
        return ExitCode::SUCCESS;
    }
    assert_eq!(what, "hold");
    note("hold");
    eprintln!("the console");
    let answer = |answer: &Answer| println!("{}", serde_json::to_string(answer).unwrap());
    if !state.join(name).exists() {
        answer(&Answer::Missing);
        return ExitCode::SUCCESS;
    }
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        note(&line);
        if state.join("ends").exists() {
            return ExitCode::SUCCESS;
        }
        answer(&match serde_json::from_str(&line).unwrap() {
            Ask::Start { .. } if state.join("no-box").exists() => Answer::Failed {
                why: "no box today".into(),
            },
            Ask::Start { .. } => Answer::Ready { place: place() },
            Ask::Pause | Ask::Resume => Answer::Done,
            Ask::Usage => Answer::Usage {
                usage: Some(VmUsage { memory: 7, cpu: 9 }),
            },
        });
    }
    note("the input ended");
    ExitCode::SUCCESS
}

fn place() -> Place {
    Place::Vsock {
        vm: "a VM".into(),
        ports: vec![(1024, 50_001), (1025, 50_002)],
    }
}

fn start() -> Ask {
    Ask::Start {
        shares: vec![Folder {
            here: r"C:\Users\Ana Maria".into(),
            there: "/mnt/c/Users/Ana Maria".into(),
        }],
        memory: Some(1 << 30),
        cpus: None,
        boot: "hidecore.share=:/mnt/c/Users/Ana%20Maria".into(),
    }
}

/// A computer with a WSL.
struct Computer {
    room: tempfile::TempDir,
}

impl Computer {
    fn new() -> Self {
        let room = tempfile::tempdir().unwrap();
        for folder in ["state", "guest"] {
            fs::create_dir(room.path().join(folder)).unwrap();
        }
        for (file, text) in [
            ("distribution.tar.gz", "system"),
            ("base.tar.gz", "base"),
            ("pasta", "pasta"),
        ] {
            fs::write(room.path().join("guest").join(file), text).unwrap();
        }
        let computer = Self { room };
        computer.knows(
            "version",
            "WSL version: 3.0.5.0\r\nKernel version: 6.18.58.1-1\r\n",
        );
        computer.knows("distributions", "Ubuntu-24.04\r\n");
        computer
    }

    fn state(&self, name: &str) -> PathBuf {
        self.room.path().join("state").join(name)
    }

    fn knows(&self, name: &str, text: &str) {
        fs::write(self.state(name), text).unwrap();
    }

    fn folder(&self) -> PathBuf {
        self.room.path().join("a folder").join("wsl")
    }

    fn wsl(&self) -> Wsl {
        let before = [PRETEND.into(), OsString::from(self.state(""))];
        let known = self.state("folder");
        let folder = move |name: &str| {
            assert_eq!(name, "hidecore");
            Ok(fs::read_to_string(&known).ok().map(PathBuf::from))
        };
        let program = std::env::current_exe().unwrap();
        Wsl::new(program, before.into(), Arc::new(folder))
    }

    fn delete(&self) -> io::Result<()> {
        Deletion::of(self.wsl(), self.folder())?.run()
    }

    fn distribution(&self) -> Distribution {
        let package = Package::in_folder(&self.room.path().join("guest")).unwrap();
        Distribution::new(self.wsl(), self.folder(), package)
    }

    fn start(&self) -> io::Result<Held> {
        let console = self.room.path().join("console.log");
        self.distribution().start(&start(), &console)
    }

    fn why_not(&self) -> String {
        self.start().err().expect("it does not start").to_string()
    }

    /// What was done since the last time, without what the launcher was told.
    fn done(&self) -> Vec<String> {
        let asked = fs::read_to_string(self.state("asked")).unwrap_or_default();
        let _ = fs::remove_file(self.state("asked"));
        let lines = asked.lines().filter(|line| !line.starts_with('{'));
        lines.map(String::from).collect()
    }
}

fn first_start(computer: &Computer) {
    let held = computer.start().unwrap();
    assert!(held.running());
    assert_eq!(*held.place(), place());
    assert_eq!(computer.done(), ["import", "hold", "install", "hold"]);
    let known = fs::read_to_string(computer.state("distributions")).unwrap();
    assert_eq!(known, "Ubuntu-24.04\r\nhidecore\r\n");
    assert!(!computer.folder().join("importing").exists());
    let console = fs::read_to_string(computer.room.path().join("console.log")).unwrap();
    assert_eq!(console.trim(), "the console");
}

fn next_start(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.done();
    let _held = computer.start().unwrap();
    assert_eq!(computer.done(), ["hold"]);
}

fn update(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.done();
    fs::write(computer.room.path().join("guest/base.tar.gz"), "base 2").unwrap();
    let _held = computer.start().unwrap();
    assert_eq!(computer.done(), ["hold", "install", "hold"]);
}

fn somebody_elses(computer: &Computer) {
    computer.knows("distributions", "Ubuntu-24.04\r\nHideCore\r\n");
    assert!(computer.why_not().contains("not hideCore's"));
    assert_eq!(computer.done(), [""; 0]);
}

fn cut_short(computer: &Computer) {
    computer.knows("cannot-import", "the disk is full");
    assert!(computer.why_not().ends_with("the disk is full"));
    assert!(computer.folder().join("ext4.vhdx").exists());
    fs::remove_file(computer.state("cannot-import")).unwrap();
    drop(computer.start().unwrap());
    assert_eq!(
        computer.done(),
        [
            "import",
            "import",
            "hold",
            "install",
            "hold",
            "the input ended"
        ]
    );
    // And one that was only not written down as done.
    fs::write(computer.folder().join("importing"), "").unwrap();
    drop(computer.start().unwrap());
    assert_eq!(computer.done(), ["hold", "the input ended"]);
}

fn lost(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.knows("distributions", "Ubuntu-24.04\r\n");
    assert!(computer.why_not().contains("images and volumes"));
    assert!(computer.folder().join("ext4.vhdx").exists());
}

fn missing(computer: &Computer) {
    fs::remove_file(computer.state("version")).unwrap();
    assert!(computer.why_not().contains("wsl --install"));
    computer.knows("old", "");
    assert!(computer.why_not().contains("wsl --update"));
    computer.knows(
        "version",
        "WSL-Version: 2.4.0.0\r\nKernelversion: 5.15.167.4-1\r\n",
    );
    assert!(computer.why_not().contains("wsl --update"));
    let nowhere = Wsl::new(
        computer.state("no such program"),
        Vec::new(),
        Arc::new(|_: &str| Ok(None)),
    );
    let error = nowhere.check().unwrap_err().to_string();
    assert!(error.contains("wsl --install"), "{error}");
    assert_eq!(computer.done(), [""; 0]);
}

fn complaints(computer: &Computer) {
    computer.knows("no-box", "");
    assert_eq!(computer.why_not(), "no box today");
    fs::remove_file(computer.state("no-box")).unwrap();
    computer.knows("ends", "");
    assert_eq!(computer.why_not(), "the box in WSL ended");
}

fn asked(computer: &Computer) {
    let held = computer.start().unwrap();
    held.pause().unwrap();
    held.resume().unwrap();
    assert_eq!(held.usage(), Some(VmUsage { memory: 7, cpu: 9 }));
    // As when the user ends WSL, or the agent the box.
    computer.knows("ends", "");
    assert!(held.pause().is_err());
    let until = Instant::now() + Duration::from_secs(10);
    while held.running() {
        assert!(Instant::now() < until, "it ended, and is said to run");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(held.usage(), None);
    held.kill().unwrap();
    fs::remove_file(computer.state("ends")).unwrap();

    let held = computer.start().unwrap();
    computer.done();
    held.kill().unwrap();
    assert!(!held.running());
    assert_eq!(computer.done(), ["the input ended"]);
}

fn deleting(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.done();
    // Asking changes nothing.
    drop(Deletion::of(computer.wsl(), computer.folder()).unwrap());
    assert_eq!(computer.done(), [""; 0]);
    computer.delete().unwrap();
    assert_eq!(computer.done(), ["unregister"]);
    assert!(!computer.folder().exists());
    let known = fs::read_to_string(computer.state("distributions")).unwrap();
    assert!(known.contains("Ubuntu-24.04"), "{known}");
    computer.delete().unwrap();
    assert_eq!(computer.done(), [""; 0]);
}

fn deleting_somebody_elses(computer: &Computer) {
    // Also with a disk in hideCore's own folder.
    drop(computer.start().unwrap());
    computer.done();
    for theirs in [
        computer.room.path().join("guest"),
        r"D:\wsl\hidecore".into(),
    ] {
        computer.knows("folder", &theirs.to_string_lossy());
        let why = computer.delete().unwrap_err().to_string();
        assert!(why.contains("not hideCore's"), "{why}");
        assert_eq!(computer.done(), [""; 0]);
        assert!(computer.folder().join("ext4.vhdx").exists());
    }
}

fn deleting_a_forgotten_one(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.done();
    fs::remove_file(computer.state("folder")).unwrap();
    computer.delete().unwrap();
    assert_eq!(computer.done(), [""; 0]);
    assert!(!computer.folder().exists());
}
