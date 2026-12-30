//! The whole program on Linux, with a small script for QEMU: it says on the monitor what QEMU
//! says, and on the installer's port what hideOS's installer says.

#![cfg(target_os = "linux")]

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hidecore_core::computer::{Choices, DISK, DISK_SIZE, ENDED, Ended, INSTALLER, Kept, Now};
use hidecore_core::computer::{Order, SETTINGS};
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{FrameDecoder, encode};
use rustix::process::{Pid, Signal, kill_process, test_kill_process};

/// What it does differs by the files in the home folder.
const QEMU: &str = r#"#!/bin/bash
case "$*" in
    "-device help") echo 'name "virtio-sound-pci", bus PCI'; exit ;;
    "-audiodev help") echo none; exit ;;
    "-display help") echo dbus; exit ;;
esac
echo $$ > "$HOME/pid"
echo "$*" > "$HOME/told"
if [ -f "$HOME/refuses" ]; then
    echo "qemu-system-x86_64: -device one: no such device" >&2
    exit 1
fi
for word; do
    case $word in
        socket,id=monitor,fd=*) monitor=${word##*=} ;;
        socket,id=port0,fd=*) port=${word##*=} ;;
    esac
done
say() { echo "$1" >&$monitor; }
full='{"event": "BLOCK_IO_ERROR", "data": {"action": "stop", "nospace": true, "reason": "No space left on device"}}'
event() { say "{\"event\": \"$1\", \"data\": {\"guest\": true, \"reason\": \"$2\"}}"; }
off() { event SHUTDOWN guest-shutdown; exit; }
[ -f "$HOME/slow" ] && sleep 1
say '{"QMP": {"version": {}, "capabilities": []}}'
read -r _ <&$monitor
say '{"return": {}}'
if [ -n "$port" ]; then
    echo '{"state":"asking","disks":[{"path":"/dev/vda","bytes":9,"empty":true}]}' >&$port
    read -r answer <&$port
    echo "$answer" > "$HOME/answer"
    echo '{"state":"installing","progress":0.5}' >&$port
    sleep 0.3
    [ -f "$HOME/breaks" ] || echo '{"state":"done"}' >&$port
    off
fi
[ -f "$HOME/full" ] && say "$full"
while read -r line <&$monitor; do
    say '{"return": {}}'
    case $line in
        *'"cont"'*)
            # There is room now, or not yet.
            [ -f "$HOME/full" ] && say "$full" ;;
        *quit*) event SHUTDOWN host-qmp-quit; exit ;;
        *system_powerdown*)
            echo pressed >> "$HOME/pressed"
            if [ -f "$HOME/restarts" ]; then
                # A system takes a while to go down. Only the latest of what is told is heard.
                until [ -f "$HOME/heard" ]; do sleep 0.02; done
                rm "$HOME/restarts"
                event RESET guest-reset
            else
                off
            fi ;;
    esac
done
"#;

/// It lives for as long as its socket, as passt does.
const PASST: &str = r#"#!/bin/bash
echo "$*" > "$HOME/network"
for end; do :; done
if [ -f "$HOME/no-network" ]; then
    echo "passt: unknown option --map-host-loopback" >&2
    exit 1
fi
if [ -f "$HOME/loses-network" ]; then
    sleep 1
    exit 1
fi
cat <&$end > /dev/null
"#;

struct Home {
    folder: tempfile::TempDir,
    paths: Paths,
}

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path();
        let paths = Paths::for_home(home);
        for folder in [
            paths.computer("work"),
            paths.run_dir.clone(),
            home.join("bin"),
            home.join(".config/qemu/firmware"),
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        let choices = Choices {
            cpus: 2,
            memory: 2 << 30,
            sharp: false,
        };
        let kept = Kept {
            system: "hideos".into(),
            edition: "workstation".into(),
            choices,
        };
        let kept = serde_json::to_vec(&kept).unwrap();
        fs::write(paths.computer("work").join(SETTINGS), kept).unwrap();
        for (name, text) in [("qemu-system-x86_64", QEMU), ("passt", PASST)] {
            let file = home.join("bin").join(name);
            fs::write(&file, text).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let firmware = home.join("firmware.fd");
        fs::write(&firmware, "settings").unwrap();
        // It comes before those of the computer.
        let described = format!(
            r#"{{"interface-types":["uefi"],"features":[],
               "mapping":{{"device":"flash","executable":{{"filename":{firmware:?},"format":"raw"}},
                           "nvram-template":{{"filename":{firmware:?},"format":"raw"}}}},
               "targets":[{{"architecture":"x86_64","machines":["pc-q35-*"]}}]}}"#
        );
        fs::write(home.join(".config/qemu/firmware/00.json"), described).unwrap();
        Self { folder, paths }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn mark(&self, name: &str) {
        fs::write(self.file(name), "").unwrap();
    }

    fn start(&self) -> Child {
        let bin = self.file("bin").into_os_string().into_string().unwrap();
        Command::new(env!("CARGO_BIN_EXE_hidecore-computer"))
            .args(["work", "--home"])
            .arg(self.folder.path())
            .env("HOME", self.folder.path())
            .env("PATH", format!("{bin}:/usr/local/bin:/usr/bin:/bin"))
            .env("HIDECORE_EMULATE", "1")
            // Nor a screen: these are not for whoever sits there.
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn connect(&self) -> Daemon {
        let socket = self.paths.computer_socket("work");
        let mut stream = None;
        until(|| {
            stream = UnixStream::connect(&socket).ok();
            stream.is_some()
        });
        let stream = stream.unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        Daemon {
            stream,
            frames: FrameDecoder::new(),
        }
    }

    fn ended(&self) -> Option<String> {
        let text = fs::read(self.paths.computer("work").join(ENDED)).unwrap();
        serde_json::from_slice::<Ended>(&text).unwrap().error
    }

    fn told(&self, name: &str) -> String {
        fs::read_to_string(self.file(name)).unwrap_or_default()
    }

    /// QEMU's own number, once it is there.
    fn qemu(&self) -> Pid {
        until(|| self.told("pid").ends_with('\n'));
        Pid::from_raw(self.told("pid").trim().parse().unwrap()).unwrap()
    }
}

/// In the place of the daemon.
struct Daemon {
    stream: UnixStream,
    frames: FrameDecoder,
}

impl Daemon {
    fn order(&mut self, order: Order) {
        self.stream.write_all(&encode(&order).unwrap()).unwrap();
    }

    /// `None` at the end.
    fn next(&mut self) -> Option<Now> {
        loop {
            if let Some(now) = self.frames.next_message().unwrap() {
                return Some(now);
            }
            let mut buffer = [0; 1024];
            match self.stream.read(&mut buffer) {
                Ok(0) => return None,
                Ok(read) => self.frames.push(&buffer[..read]),
                Err(error) if error.kind() == ErrorKind::ConnectionReset => return None,
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn hears(&mut self, is: impl Fn(Now) -> bool) {
        while !is(self.next().expect("it ended")) {}
    }
}

fn until(mut is: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is() {
        assert!(begun.elapsed() < Duration::from_secs(20), "never");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn it_starts_restarts_and_turns_off() {
    let home = Home::new();
    home.mark("restarts");
    let mut program = home.start();
    let mut daemon = home.connect();
    daemon.hears(|now| now.on && !now.leaving);
    // The user chose Restart where the system inside asked.
    daemon.order(Order::TurnOff);
    daemon.hears(|now| now.leaving);
    home.mark("heard");
    daemon.hears(|now| now.on && !now.leaving);
    daemon.order(Order::TurnOff);
    while daemon.next().is_some() {}
    assert!(program.wait().unwrap().success());
    assert_eq!(home.ended(), None);
    assert_eq!(home.told("pressed").lines().count(), 2);

    let folder = home.paths.computer("work");
    assert_eq!(fs::read(folder.join("firmware")).unwrap(), b"settings");
    let id = fs::read_to_string(folder.join("identifier")).unwrap();
    assert!(home.told("told").contains(&format!("-uuid {}", id.trim())));
    // The computer's own 127.0.0.1 is nobody else's.
    let network = home.told("network");
    assert!(network.contains("--no-map-gw --map-host-loopback none"));
}

#[test]
fn its_plug_is_pulled() {
    let home = Home::new();
    let mut program = home.start();
    let mut daemon = home.connect();
    daemon.hears(|now| now.on);
    daemon.order(Order::Cut);
    while daemon.next().is_some() {}
    assert!(program.wait().unwrap().success());
    assert_eq!((home.ended(), home.told("pressed")), (None, String::new()));
}

#[test]
fn a_system_is_installed() {
    let home = Home::new();
    let folder = home.paths.computer("work");
    fs::write(folder.join(INSTALLER), "the installer").unwrap();
    // Of one that was cut short.
    fs::write(folder.join(DISK), "half a system").unwrap();
    fs::write(folder.join("firmware"), "old ones").unwrap();
    let mut program = home.start();
    let mut daemon = home.connect();
    daemon.hears(|now| now.installing == Some(50));
    while daemon.next().is_some() {}
    assert!(program.wait().unwrap().success());
    assert_eq!(home.ended(), None);
    assert!(home.told("answer").contains(r#""disk":"/dev/vda""#));
    assert!(!folder.join(INSTALLER).exists());
    assert_eq!(folder.join(DISK).metadata().unwrap().len(), DISK_SIZE);
    assert_eq!(fs::read(folder.join("firmware")).unwrap(), b"settings");
}

#[test]
fn an_installer_that_does_not_finish_is_told() {
    let home = Home::new();
    home.mark("breaks");
    let folder = home.paths.computer("work");
    fs::write(folder.join(INSTALLER), "the installer").unwrap();
    home.start().wait().unwrap();
    let error = home.ended().unwrap();
    assert!(error.contains("ended"), "{error}");
    assert!(folder.join(INSTALLER).exists());
}

#[test]
fn why_there_is_no_qemu_is_told() {
    let home = Home::new();
    home.mark("refuses");
    assert!(!home.start().wait().unwrap().success());
    let error = home.ended().unwrap();
    assert_eq!(error, "QEMU ended: -device one: no such device");
}

#[test]
fn qemu_ends_with_the_program() {
    let home = Home::new();
    let mut program = home.start();
    home.connect().hears(|now| now.on);
    let qemu = home.qemu();
    program.kill().unwrap();
    program.wait().unwrap();
    until(|| test_kill_process(qemu).is_err() || is_dead(qemu));
}

#[test]
fn a_full_disk_is_told_until_there_is_room() {
    let home = Home::new();
    home.mark("full");
    let mut program = home.start();
    let mut daemon = home.connect();
    daemon.hears(|now| now.disk_full);
    fs::remove_file(home.file("full")).unwrap();
    daemon.hears(|now| now.on && !now.disk_full);
    daemon.order(Order::Cut);
    program.wait().unwrap();
}

#[test]
fn a_network_that_never_was_is_why_it_does_not_start() {
    let home = Home::new();
    home.mark("no-network");
    // QEMU takes longer to start than that.
    home.mark("slow");
    assert!(!home.start().wait().unwrap().success());
    let error = home.ended().unwrap();
    assert_eq!(
        error,
        "its network cannot start: passt ended: unknown option --map-host-loopback"
    );
}

#[test]
fn a_network_that_ends_and_a_window_that_cannot_be_are_told() {
    let home = Home::new();
    home.mark("loses-network");
    let mut program = home.start();
    let mut daemon = home.connect();
    daemon.hears(|now| now.no_network && now.no_window && now.on);
    daemon.order(Order::TurnOff);
    while daemon.next().is_some() {}
    assert!(program.wait().unwrap().success());
    assert_eq!(home.ended(), None);
}

/// Nobody may have taken note of its end yet: it has another parent now.
fn is_dead(process: Pid) -> bool {
    let status = Path::new("/proc").join(process.as_raw_nonzero().to_string());
    let status = fs::read_to_string(status.join("status")).unwrap_or_default();
    status.contains("State:\tZ") || status.is_empty()
}

#[test]
fn the_end_of_the_session_turns_it_off() {
    let home = Home::new();
    let mut program = home.start();
    home.connect().hears(|now| now.on);
    kill_process(Pid::from_child(&program), Signal::TERM).unwrap();
    assert!(program.wait().unwrap().success());
    assert_eq!(home.told("pressed").lines().count(), 1);
    assert_eq!(home.ended(), None);
}
