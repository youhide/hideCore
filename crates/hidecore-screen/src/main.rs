//! `hidecore-screen`: shows the windows of Linux programs as the Mac's own (ADR 0040, 5).
//!
//! The windows belong to the compositor in the VM. This one draws what it says and tells it what the
//! user does. It ends with the stream, its standard input, and a new one gets all windows again.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;

    hidecore_platform::log::begin("hidecore-screen");
    // The daemon has the other end. There is no path to it that somebody else could take.
    let stream = std::io::stdin().as_fd().try_clone_to_owned();
    let stream = stream.map(UnixStream::from).and_then(|stream| {
        stream.peer_addr()?;
        Ok(stream)
    });
    let Err(error) = stream.and_then(hidecore_screen::show);
    hidecore_platform::log::line(format_args!("{error}"));
    std::process::ExitCode::FAILURE
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("hidecore-screen: only on a Mac");
    std::process::exit(1);
}
