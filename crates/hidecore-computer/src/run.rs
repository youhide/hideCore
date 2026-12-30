use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;
use hidecore_core::computer::{self, DISK, DISK_SIZE, ENDED, Ended, INSTALLER, Now, Order};
use hidecore_core::machine::check_name;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_platform::ipc::{Listener, Stream, forget};
use hidecore_platform::log;
#[cfg(target_os = "macos")]
use hidecore_platform::macos::{
    Disk, DiskSync,
    computer::{Computer, Event, Port, Remote, run},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use crate::install::{self, News};
#[cfg(target_os = "linux")]
use crate::linux::{Computer, Disk, Event, Port, Remote, run};

/// Its screen at first, in points: the size at which hideOS is quick without 3D.
const SCREEN: (u32, u32) = (1440, 900);

#[derive(Parser)]
#[command(
    name = "hidecore-computer",
    version,
    about = "One of hideCore's computers"
)]
struct Args {
    name: String,
    /// The home folder that hideCore's own is in.
    #[arg(long)]
    home: PathBuf,
}

pub fn main() -> ExitCode {
    let args = Args::parse();
    if let Err(error) = check_name(&args.name) {
        log!("{error}");
        return ExitCode::FAILURE;
    }
    let paths = Paths::for_home(&args.home);
    // Where the daemon writes, too: `hidecore logs` shows both.
    if let Err(error) = log::to_file(&paths.daemon_log()) {
        log!("the log: {error}");
    }
    let folder = paths.computer(&args.name);
    let _lock = match computer::lock(&folder) {
        Ok(lock) => lock,
        // The other one says how it ends.
        Err(error) => {
            log!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let error = match start(&args.name, &paths, &folder) {
        Ok(()) => "its window ended".to_owned(),
        Err(error) => error.to_string(),
    };
    note_end(&folder, Some(error));
    ExitCode::FAILURE
}

fn note_end(folder: &Path, error: Option<String>) {
    let written = serde_json::to_vec(&Ended { error })
        .map_err(io::Error::other)
        .and_then(|text| std::fs::write(folder.join(ENDED), text));
    if let Err(error) = written {
        log!("{error}");
    }
}

/// Only returns if it cannot be started.
fn start(name: &str, paths: &Paths, folder: &Path) -> io::Result<()> {
    let kept = computer::read(folder)?;
    let mut disks = vec![disk(folder.join(DISK), false)];
    let now = watch::Sender::new(Now::default());
    let installer = folder.join(INSTALLER);
    let mut ports = Vec::new();
    let mut installs = None;
    if installer.exists() {
        // One that was cut short begins anew: nobody has used it yet.
        let _ = std::fs::remove_file(folder.join("firmware"));
        std::fs::File::create(&disks[0].path)?.set_len(DISK_SIZE)?;
        disks.push(disk(installer, true));
        let (theirs, ours) = UnixStream::pair()?;
        ports.push(Port {
            name: install::PORT.to_owned(),
            stream: Arc::new(theirs),
        });
        now.send_modify(|now| now.installing = Some(0));
        installs = Some(follow_install(ours, now.clone()));
    }
    let computer = Computer {
        name: name.to_owned(),
        cpus: kept.choices.cpus as usize,
        memory: kept.choices.memory,
        disks,
        #[cfg(target_os = "macos")]
        shares: Vec::new(),
        ports,
        folder: folder.to_owned(),
        screen: SCREEN,
        is_sharp: kept.choices.sharp,
        is_shown: installs.is_none(),
    };
    let told = now.subscribe();
    let socket = paths.computer_socket(name);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let listener = runtime.block_on(async { Listener::bind(&socket) })?;
    std::thread::spawn(move || runtime.block_on(serve(listener, told)));
    let folder = folder.to_owned();
    run(&computer, move |event| match event {
        // It may be a restart, chosen where it asked whether to turn off.
        Event::Started => now.send_modify(|now| {
            (now.on, now.leaving, now.stays_on) = (true, false, false);
        }),
        Event::Shown => now.send_modify(|now| now.shown = true),
        Event::Leaving => now.send_modify(|now| (now.leaving, now.stays_on) = (true, false)),
        Event::Hidden => now.send_modify(|now| now.shown = false),
        #[cfg(target_os = "linux")]
        Event::Trouble(trouble, is) => now.send_modify(|now| now.set(trouble, is)),
        Event::StaysOn => now.send_modify(|now| (now.leaving, now.stays_on) = (false, true)),
        Event::Ended(how) => {
            let error = how.err().or_else(|| installed(&folder, installs.as_ref()?));
            note_end(&folder, error);
            let _ = forget(&socket);
        }
    })
    .map_err(io::Error::other)
}

fn disk(path: PathBuf, read_only: bool) -> Disk {
    Disk {
        path,
        read_only,
        // As the engine's own (ADR 0012).
        #[cfg(target_os = "macos")]
        sync: DiskSync::Fsync,
    }
}

/// How an installation went, once that is known.
type Outcome = Arc<Mutex<Option<io::Result<()>>>>;

/// Has the system installed, on a thread of its own.
fn follow_install(stream: UnixStream, now: watch::Sender<Now>) -> Outcome {
    let outcome = Outcome::default();
    let known = outcome.clone();
    std::thread::spawn(move || {
        let ended = install::install(stream, |news| {
            let News::Part(part) = news else {
                return Remote.show();
            };
            now.send_if_modified(|now| {
                let part = Some((part.clamp(0., 1.) * 100.) as u8);
                std::mem::replace(&mut now.installing, part) != part
            });
        });
        let went = ended.is_ok();
        *known.lock().expect("never poisoned") = Some(ended);
        if went {
            // It turns itself off, and this program ends with it.
            std::thread::sleep(Duration::from_secs(60));
        }
        Remote.cut();
    });
    outcome
}

/// Takes the installer away if it did its work, or says why it did not.
fn installed(folder: &Path, outcome: &Outcome) -> Option<String> {
    let outcome = outcome.lock().expect("never poisoned").take();
    let error = match outcome {
        Some(Ok(())) => std::fs::remove_file(folder.join(INSTALLER)).err(),
        Some(Err(error)) => Some(error),
        None => Some(io::Error::other("it ended before its system was installed")),
    };
    error.map(|error| error.to_string())
}

async fn serve(mut listener: Listener, now: watch::Receiver<Now>) {
    loop {
        match listener.accept().await {
            Ok(client) => {
                // Who asked for something that cannot be read, or left, is not waited for.
                tokio::spawn(talk(client, now.clone()));
            }
            Err(error) => {
                log!("{error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn talk(client: Stream, mut now: watch::Receiver<Now>) -> io::Result<()> {
    let (mut orders, mut answers) = tokio::io::split(client);
    let tells = async {
        loop {
            let frame = encode(&*now.borrow_and_update()).map_err(io::Error::other)?;
            answers.write_all(&frame).await?;
            if now.changed().await.is_err() {
                return Ok(());
            }
        }
    };
    let listens = async {
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 1024];
        loop {
            match orders.read(&mut buffer).await? {
                0 => return Ok(()),
                read => decoder.push(&buffer[..read]),
            }
            while let Some(order) = decoder.next_message().map_err(io::Error::other)? {
                match order {
                    Order::Show => Remote.show(),
                    Order::Hide => Remote.hide(),
                    Order::TurnOff => Remote.turn_off(),
                    Order::Cut => Remote.cut(),
                }
            }
        }
    };
    tokio::select! {
        ended = tells => ended,
        ended = listens => ended,
    }
}
