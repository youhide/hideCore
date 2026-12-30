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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hidecore_core::disk::{Copied, Stage};
use hidecore_core::model::VmUsage;
use hidecore_core::wsl::{Answer, Ask, Folder, Place, Room, Trimming};
use hidecore_platform::files;
use hidecore_wsl::{
    Deletion, Distribution, Held, Package, Wsl, forget, note, noted, put_note_aside,
};

const PRETEND: &str = "--pretend-to-be-wsl";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == PRETEND) {
        return pretend(Path::new(&args[1]), &args[2..]);
    }
    type Test = (&'static str, fn(&Computer));
    let tests: [Test; 20] = [
        ("the_first_start_imports_and_unpacks", first_start),
        ("the_next_start_only_holds", next_start),
        ("an_update_unpacks_the_new_system", update),
        ("somebody_elses_distribution_is_left_alone", somebody_elses),
        ("an_import_that_was_cut_short_is_made_again", cut_short),
        ("a_lost_distribution_keeps_its_disk", lost),
        ("what_is_missing_is_named", missing),
        ("why_it_does_not_start", complaints),
        ("it_is_asked_and_ends", asked),
        ("what_is_in_the_disk", room),
        ("the_disk_is_copied_and_compacted", compacting),
        ("a_copy_is_the_user_s_alone", copies_are_private),
        ("only_what_was_made_is_deleted", a_stranger_s_file_stays),
        ("a_note_that_a_power_cut_broke", a_broken_note),
        ("a_start_waits_for_the_end_of_compacting", waits),
        ("a_start_is_given_up_at_the_end", given_up),
        ("a_copy_goes_with_the_data", deleting_a_copy),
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
        ["--list", "--running", "--quiet"] => print!("{}", list()),
        ["--terminate", "hidecore"] => note("terminate"),
        ["--manage", "hidecore", "--compact"] => {
            note("compact");
            if let Some(why) = said("cannot-compact") {
                println!("{why}");
                return ExitCode::FAILURE;
            }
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
            own,
            what @ ("room" | "trim" | "look"),
        ] => {
            // The one that was imported may not know these.
            assert!(own.starts_with("/hidecore/guest/base-"), "{own}");
            let name = own.split('/').nth(3).unwrap();
            assert!(state.join(name).exists());
            note(what);
            let trimmed = (what == "trim").then_some(3);
            for done in 1..=2 * u64::from(what == "trim") {
                let line = Trimming { done, total: 2 };
                println!("{}", serde_json::to_string(&line).unwrap());
            }
            if state.join("hangs").exists() {
                std::thread::sleep(Duration::from_secs(60));
            }
            let room = Room {
                used: 7,
                trimmed,
                errors: Some(0),
                damaged: (what == "look").then_some(1),
            };
            println!("{}", serde_json::to_string(&room).unwrap());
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
            let busy = state.join("compacting");
            if let Ok(times) = fs::read_to_string(&busy) {
                match times.parse::<u32>().unwrap() - 1 {
                    0 => fs::remove_file(busy).unwrap(),
                    more => fs::write(busy, more.to_string()).unwrap(),
                }
                println!("In progress.\r\nError code: Wsl/Service/E_ILLEGAL_STATE_CHANGE");
                return ExitCode::FAILURE;
            }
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
        if state.join("mute").exists() {
            continue;
        }
        answer(&match serde_json::from_str(&line).unwrap() {
            Ask::Start { .. } if state.join("no-box").exists() => Answer::Failed {
                why: "no box today".into(),
            },
            Ask::Start { .. } => Answer::Ready {
                place: place(),
                kvm: true,
                keeps: 1 << 30,
            },
            Ask::Pause | Ask::Resume | Ask::Haste { .. } => Answer::Done,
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
    /// Whether hideCore ends.
    ends: AtomicBool,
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
        let computer = Self {
            room,
            ends: AtomicBool::new(false),
        };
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

    fn deletion(&self) -> io::Result<Deletion> {
        Deletion::of(self.wsl(), self.folder())
    }

    fn delete(&self) -> io::Result<()> {
        self.deletion()?.run()
    }

    fn distribution(&self) -> Distribution {
        let package = Package::in_folder(&self.room.path().join("guest")).unwrap();
        Distribution::new(self.wsl(), self.folder(), package)
    }

    fn start(&self) -> io::Result<Held> {
        let console = self.room.path().join("console.log");
        self.distribution().start(
            &start(),
            &console,
            &mut |why| self.knows("waited", &why),
            &self.ends,
        )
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
    // It is asked to make haste only when that changes.
    assert!(held.mind_room(100 << 30).unwrap() > 0);
    for _ in 0..2 {
        assert_eq!(held.mind_room(3 << 30).unwrap(), 0);
    }
    held.mind_room(100 << 30).unwrap();
    let all = fs::read_to_string(computer.state("asked")).unwrap();
    let haste: Vec<_> = all.lines().filter(|line| line.contains("haste")).collect();
    let wanted = [true, false].map(|on| serde_json::to_string(&Ask::Haste { on }).unwrap());
    assert_eq!(haste, wanted);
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

fn room(computer: &Computer) {
    drop(computer.start().unwrap());
    let distribution = computer.distribution();
    let (used, trimmed) = (7, None);
    let holds = |trimmed| Room {
        used,
        trimmed,
        errors: Some(0),
        damaged: None,
    };
    assert_eq!(distribution.room().unwrap(), holds(trimmed));
    assert_eq!(distribution.look().unwrap().damaged, Some(1));
    let trimmed = Some(3);
    let mut told = Vec::new();
    let mut tell = |done, total| {
        told.push((done, total));
        true
    };
    let room = distribution.trim(&mut tell).unwrap();
    assert_eq!(room, Some(holds(trimmed)));
    assert_eq!(told, [(1, 2), (2, 2)]);
    // Who does not want more need not wait for the end.
    fs::write(computer.state("hangs"), "").unwrap();
    let began = Instant::now();
    assert_eq!(distribution.trim(&mut |_, _| false).unwrap(), None);
    assert!(began.elapsed() < Duration::from_secs(30));
    fs::remove_file(computer.state("hangs")).unwrap();
    assert_eq!(distribution.others().unwrap(), ["Ubuntu-24.04"]);
    distribution.can_compact().unwrap();
    computer.knows("version", "Versão do WSL: 2.7.10.0\r\n");
    let why = distribution.can_compact().unwrap_err().to_string();
    assert!(
        why.contains("is 2.7.10") && why.contains("wsl --update"),
        "{why}"
    );
}

fn compacting(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.done();
    let distribution = computer.distribution();
    fs::write(distribution.disk(), vec![7; 5 << 20]).unwrap();
    let folder = computer.room.path().join("some where");
    let mut copied = distribution.new_copy(&folder, "all of it").unwrap();
    let copy = copied.file.clone();
    distribution.end().unwrap();
    let mut told = Vec::new();
    let mut tell = |done, total| told.push((done, total));
    distribution.copy(&mut copied, &mut tell).unwrap();
    assert_eq!(told, [(4 << 20, 5 << 20), (5 << 20, 5 << 20)]);
    assert!(fs::read(&copy).unwrap() == fs::read(distribution.disk()).unwrap());
    // What was written late, and more of it.
    assert_eq!(distribution.compare(&copied, &mut |_, _| {}).unwrap(), 0);
    let mut late = vec![7; 9 << 20];
    late[5] = 8;
    fs::write(distribution.disk(), &late).unwrap();
    assert_eq!(distribution.compare(&copied, &mut |_, _| {}).unwrap(), 3);
    assert!(fs::read(&copy).unwrap() == late);
    assert_eq!(distribution.compare(&copied, &mut |_, _| {}).unwrap(), 0);
    distribution.compact().unwrap();
    assert_eq!(computer.done(), ["terminate", "compact"]);
    computer.knows("cannot-compact", "Not today.");
    let why = distribution.compact().unwrap_err().to_string();
    assert_eq!(why, "WSL did not compact hideCore's disk: Not today.");
}

fn copies_are_private(computer: &Computer) {
    drop(computer.start().unwrap());
    let distribution = computer.distribution();
    // As on a drive where everybody may read what is made there.
    let drive = computer.room.path().join("another drive");
    let own = drive.join("hideCore copy");
    fs::create_dir_all(&own).unwrap();
    let is_private = |path: &Path| !files::only_users(path).unwrap();
    for made_folder in [false, true] {
        let mut copied = distribution.new_copy(&own, ()).unwrap();
        assert_eq!(copied.made_folder, made_folder);
        assert!(is_private(&copied.file) && is_private(&own));
        // Who may open it stays when it is written.
        distribution.copy(&mut copied, &mut |_, _| {}).unwrap();
        assert!(is_private(&copied.file));
        assert!(forget(&computer.folder(), &copied).unwrap());
        assert!(!copied.file.exists() && own.exists() != made_folder);
        let _ = fs::remove_dir(&own);
    }
    // A folder of the user's own stays as they have it.
    let theirs = drive.join("backups");
    fs::create_dir(&theirs).unwrap();
    let copied = distribution.new_copy(&theirs, ()).unwrap();
    assert!(is_private(&copied.file) && !is_private(&theirs));
}

fn a_stranger_s_file_stays(computer: &Computer) {
    drop(computer.start().unwrap());
    let distribution = computer.distribution();
    let folder = computer.room.path().join("copies");
    fs::create_dir(&folder).unwrap();
    let stranger = folder.join("ext4.vhdx");
    fs::write(&stranger, "theirs").unwrap();
    let mut copied = distribution.new_copy(&folder, ()).unwrap();
    assert_ne!(copied.file, stranger);
    // One that took the name since. The first one stays, so that Windows gives no number twice.
    fs::rename(&copied.file, folder.join("moved")).unwrap();
    fs::write(&copied.file, "theirs too").unwrap();
    for refused in [
        distribution.copy(&mut copied, &mut |_, _| {}),
        distribution.compare(&copied, &mut |_, _| {}).map(drop),
    ] {
        let why = refused.unwrap_err().to_string();
        assert!(why.contains("another file"), "{why}");
    }
    assert!(!forget(&computer.folder(), &copied).unwrap());
    assert_eq!(fs::read(&stranger).unwrap(), b"theirs");
    assert_eq!(fs::read(&copied.file).unwrap(), b"theirs too");
    assert_eq!(noted::<()>(&computer.folder()).unwrap(), None);
}

fn a_broken_note(computer: &Computer) {
    drop(computer.start().unwrap());
    let folder = computer.folder();
    let copies = computer.room.path().join("copies");
    let copied = computer.distribution().new_copy(&copies, 7).unwrap();
    // What a power cut leaves of the next one takes nothing from the one that is there.
    fs::write(folder.join("copy.json.new"), "{\"fi").unwrap();
    assert_eq!(noted(&folder).unwrap(), Some(copied.clone()));
    let whole = Copied {
        stage: Stage::Whole,
        ..copied
    };
    note(&folder, &whole).unwrap();
    assert_eq!(noted(&folder).unwrap(), Some(whole.clone()));
    assert!(!folder.join("copy.json.new").exists());
    for broken in ["", "{\"file\""] {
        fs::write(folder.join("copy.json"), broken).unwrap();
        let why = noted::<i32>(&folder).unwrap_err().to_string();
        assert!(
            why.contains("hideCore-disk-*.vhdx") && why.contains("copy.json"),
            "{why}"
        );
        // Who deletes everything hears of it too, also once it was put aside.
        let may_stay = || computer.deletion().unwrap().may_stay();
        assert!(may_stay().unwrap().contains("hideCore-disk-*.vhdx"));
        // Until it is put aside, and the copy is there after it.
        assert!(noted::<i32>(&folder).is_err());
        let aside = put_note_aside(&folder).unwrap();
        assert_eq!(fs::read_to_string(aside).unwrap(), broken);
        assert_eq!(noted::<i32>(&folder).unwrap(), None);
        assert!(may_stay().is_some());
        fs::remove_file(folder.join("copy.json.unreadable")).unwrap();
        assert_eq!(may_stay(), None);
        assert!(whole.file.exists());
    }
}

fn waits(computer: &Computer) {
    drop(computer.start().unwrap());
    computer.done();
    computer.knows("compacting", "1");
    assert!(computer.start().unwrap().running());
    assert_eq!(computer.done(), ["hold", "the input ended"]);
    // Who waits longer hears why, in WSL's words too.
    let waited = computer.state("waited");
    assert!(!waited.exists());
    computer.knows("compacting", "9");
    assert!(computer.start().unwrap().running());
    let why = fs::read_to_string(waited).unwrap();
    assert!(
        why.contains("10 minutes at most") && why.contains("E_ILLEGAL_STATE_CHANGE"),
        "{why}"
    );
}

/// A box that says nothing, and a disk that WSL is at work on for long.
fn given_up(computer: &Computer) {
    drop(computer.start().unwrap());
    for (name, text, says) in [
        ("mute", "", "hideCore is stopping"),
        ("compacting", "1000", "E_ILLEGAL_STATE_CHANGE"),
    ] {
        computer.done();
        computer.knows(name, text);
        computer.ends.store(false, Ordering::SeqCst);
        let begun = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                computer.ends.store(true, Ordering::SeqCst);
            });
            let why = computer.why_not();
            assert!(why.contains(says), "{why}");
        });
        assert!(begun.elapsed() < Duration::from_secs(10));
        fs::remove_file(computer.state(name)).unwrap();
    }
    computer.ends.store(false, Ordering::SeqCst);
    assert!(computer.start().unwrap().running());
}

fn deleting_a_copy(computer: &Computer) {
    drop(computer.start().unwrap());
    let own = computer
        .room
        .path()
        .join("another drive")
        .join("hideCore copy");
    fs::create_dir_all(own.parent().unwrap()).unwrap();
    let before = serde_json::json!({ "images": ["one"] });
    let copied = computer.distribution().new_copy(&own, before).unwrap();
    assert!(copied.file.exists());
    assert_eq!(noted(&computer.folder()).unwrap(), Some(copied));
    computer.delete().unwrap();
    assert!(!own.exists() && own.parent().unwrap().exists());
}
