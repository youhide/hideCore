//! `mac`, or `host-exec`, and `xdg-open` in a machine (ADR 0023, 7). They run there, as whoever
//! starts them, and have no rights of their own: all they do is ask.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

use hidecore_core::asks::{Answer, Ask};
use hidecore_core::protocol::{FrameDecoder, encode};

use super::asks::FOLDER;

/// As the shell says that a program could not be run.
const NOT_RUN: u8 = 126;

/// As `xdg-open` says that it did not work.
const NOT_OPENED: u8 = 4;

/// Runs the tool called `name`, if there is one.
pub fn run(name: &str, args: &[String]) -> Option<ExitCode> {
    let (result, failed) = match name {
        "mac" | "host-exec" => (host(name, args), NOT_RUN),
        "xdg-open" => (open(args), NOT_OPENED),
        _ => return None,
    };
    Some(match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{name}: {error}");
            ExitCode::from(failed)
        }
    })
}

/// `mac COMMAND…`, or `host-exec`, which fits any computer: ends as the command does.
fn host(name: &str, args: &[String]) -> io::Result<u8> {
    if let ["-h" | "--help"] = &*args.iter().map(String::as_str).collect::<Vec<_>>() {
        println!(
            "{name} COMMAND [ARGS…] runs a command on your computer, as you, in the same folder.\n\
             {name} alone is a shell there. It has to be turned on for this machine, there:\n\
             hidecore machine set NAME commands on"
        );
        return Ok(0);
    }
    let folder = std::env::current_dir().ok();
    let terminal = hidecore_session::terminal();
    let is_at_one = terminal.is_some();
    let (stream, early) = ask(&Ask::Run {
        command: args.to_vec(),
        folder: folder.map(|folder| folder.to_string_lossy().into_owned()),
        terminal,
    })?;
    match hidecore_session::attend(stream, &early, is_at_one) {
        Ok(code) => Ok(u8::try_from(code).unwrap_or(1)),
        // As a program ends whose reader left.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        Err(error) => Err(error),
    }
}

/// `xdg-open ADDRESS`. For anything but a web address it is the distribution's
/// own, if there is one.
fn open(args: &[String]) -> io::Result<u8> {
    let address = match args {
        [address] if is_web(address) => address,
        _ => {
            const OTHER: &str = "/usr/bin/xdg-open";
            if std::path::Path::new(OTHER).exists() {
                return Err(Command::new(OTHER).args(args).exec());
            }
            return Err(io::Error::other(
                "it opens one http or https address, in the browser on your computer",
            ));
        }
    };
    ask(&Ask::Open {
        address: address.clone(),
    })?;
    Ok(0)
}

/// Only to tell whose it is. The host checks the address.
fn is_web(address: &str) -> bool {
    let scheme = address.split_once(':').map(|(scheme, _)| scheme);
    scheme.is_some_and(|scheme| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

/// Asks the host. Returns the connection once it says yes, and what already came
/// of it.
fn ask(ask: &Ask) -> io::Result<(UnixStream, Vec<u8>)> {
    let mut stream = UnixStream::connect(format!("{FOLDER}/socket")).map_err(|error| {
        io::Error::other(format!("no way to your computer from here ({error})"))
    })?;
    // Who refuses does not read it all: the answer says more than this error.
    let _ = stream.write_all(&encode(ask).map_err(io::Error::other)?);
    let mut decoder = FrameDecoder::new();
    let mut buffer = [0; 4096];
    loop {
        match decoder.next_message().map_err(io::Error::other)? {
            Some(Answer::Done) => return Ok((stream, decoder.into_remaining())),
            Some(Answer::Refused { message }) => return Err(io::Error::other(message)),
            None => {}
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return Err(io::Error::other("no answer from your computer")),
            Ok(read) => decoder.push(&buffer[..read]),
        }
    }
}
