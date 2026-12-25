use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use hidecore_core::computer::{self, DISK, ENDED, Ended, Now, Order};
use hidecore_core::machine::check_name;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_platform::ipc::{Listener, Stream, forget};
use hidecore_platform::macos::computer::{Computer, Event, Remote, run};
use hidecore_platform::macos::{Disk, DiskSync};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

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
        eprintln!("hidecore-computer: {error}");
        return ExitCode::FAILURE;
    }
    let paths = Paths::for_home(&args.home);
    let folder = paths.computer(&args.name);
    let _lock = match computer::lock(&folder) {
        Ok(lock) => lock,
        // The other one says how it ends.
        Err(error) => {
            eprintln!("hidecore-computer: {error}");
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
        eprintln!("hidecore-computer: {error}");
    }
}

/// Only returns if it cannot be started.
fn start(name: &str, paths: &Paths, folder: &Path) -> io::Result<()> {
    let kept = computer::read(folder)?;
    let computer = Computer {
        name: name.to_owned(),
        cpus: kept.choices.cpus as usize,
        memory: kept.choices.memory,
        disks: vec![Disk {
            path: folder.join(DISK),
            read_only: false,
            // As the engine's own (ADR 0012).
            sync: DiskSync::Fsync,
        }],
        shares: Vec::new(),
        folder: folder.to_owned(),
        screen: SCREEN,
        is_sharp: kept.choices.sharp,
        is_shown: true,
    };
    let now = watch::Sender::new(Now::default());
    let told = now.subscribe();
    let socket = paths.computer_socket(name);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let listener = runtime.block_on(async { Listener::bind(&socket) })?;
    std::thread::spawn(move || runtime.block_on(serve(listener, told)));
    let folder = folder.to_owned();
    run(&computer, move |event| match event {
        Event::Started => now.send_modify(|now| now.on = true),
        Event::Shown => now.send_modify(|now| now.shown = true),
        Event::Leaving => now.send_modify(|now| (now.leaving, now.stays_on) = (true, false)),
        Event::Hidden => now.send_modify(|now| now.shown = false),
        Event::StaysOn => now.send_modify(|now| (now.leaving, now.stays_on) = (false, true)),
        Event::Ended(how) => {
            note_end(&folder, how.err());
            let _ = forget(&socket);
        }
    })
    .map_err(io::Error::other)
}

async fn serve(mut listener: Listener, now: watch::Receiver<Now>) {
    loop {
        match listener.accept().await {
            Ok(client) => {
                // Who asked for something that cannot be read, or left, is not waited for.
                tokio::spawn(talk(client, now.clone()));
            }
            Err(error) => {
                eprintln!("hidecore-computer: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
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
