//! `hidecore-screen`: shows the windows of Linux programs as the Mac's own (ADR 0040, 5).
//!
//! The windows belong to the compositor in the VM. This one draws what it says and tells it what the
//! user does. It ends with the stream, and a new one gets all windows again.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::process::ExitCode;

    use clap::Parser;

    #[derive(Parser)]
    #[command(
        name = "hidecore-screen",
        version,
        about = "Shows the windows of Linux programs"
    )]
    struct Args {
        /// Where the compositor is reached.
        #[arg(long)]
        socket: PathBuf,
    }

    let args = Args::parse();
    let shown = UnixStream::connect(&args.socket).and_then(hidecore_screen::show);
    let Err(error) = shown;
    eprintln!("hidecore-screen: {error}");
    ExitCode::FAILURE
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("hidecore-screen: only on a Mac");
    std::process::exit(1);
}
