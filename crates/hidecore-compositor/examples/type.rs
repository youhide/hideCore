//! Runs a program under the compositor, types into it, and measures: `type SCALE FILE.ppm PROGRAM
//! [ARGUMENT…]`. The program finds the compositor by itself. The picture shows what a Mac would.

#[cfg(target_os = "linux")]
#[path = "../tests/screen/mod.rs"]
mod screen;

#[cfg(target_os = "linux")]
fn main() {
    use std::process::Command;
    use std::time::Duration;

    let mut arguments = std::env::args().skip(1);
    let scale: u32 = arguments
        .next()
        .expect("a scale")
        .parse()
        .expect("a number");
    let file = std::path::PathBuf::from(arguments.next().expect("a file"));
    let program = arguments.next().expect("a program");
    let mut desk = screen::Desk::new(scale, Duration::from_secs(60));
    let mut program = Command::new(program)
        .args(arguments)
        .env("WAYLAND_DISPLAY", desk.display())
        .env_remove("DISPLAY")
        .spawn()
        .expect("the program starts");
    let quiet = Duration::from_millis(1500);
    let window = desk.wait_for_window();
    desk.focus(Some(window), &[]);
    let asked = desk.configure(window, Some((900, 600)), scale);
    desk.until("the size", |desk| desk.has_answer(window, asked));
    desk.until_quiet(quiet);
    let shown = &desk.windows[&window];
    println!("{:?}", shown.facts);
    println!(
        "size {:?} at {}, opaque: {}",
        shown.canvas.size(),
        shown.scale,
        shown.opaque
    );

    // Each letter with time for its picture.
    let (mut times, mut bytes) = (Vec::new(), Vec::new());
    let text = "the quick brown fox jumps over the lazy dog ";
    for letter in text.chars() {
        let shown = desk.windows.get_mut(&window).expect("it is there");
        shown.bytes = 0;
        let had = shown.complete;
        desk.key(screen::code(letter), true);
        times.push(desk.until("the letter", |desk| desk.windows[&window].complete > had));
        desk.key(screen::code(letter), false);
        std::thread::sleep(Duration::from_millis(30));
        desk.listen(Duration::ZERO);
        bytes.push(desk.windows[&window].bytes);
    }
    times.sort();
    bytes.sort_unstable();
    let middle = text.len() / 2;
    let (least, most) = (times[0], times[text.len() - 1]);
    println!(
        "from a key to its picture: {:?} ({least:?} to {most:?})",
        times[middle]
    );
    println!(
        "bytes: {} ({} to {})",
        bytes[middle],
        bytes[0],
        bytes[text.len() - 1]
    );

    // With no window that has the keys, no cursor blinks.
    desk.focus(None, &[]);
    desk.until_quiet(quiet);
    let (worked, idle) = (desk.worked(), Duration::from_secs(10));
    std::thread::sleep(idle);
    println!(
        "idle for {idle:?}: {:?} of a processor",
        desk.worked().saturating_sub(worked)
    );
    println!("memory: {} kB", desk.memory());
    desk.listen(Duration::ZERO);
    desk.save(window, &file);
    program.kill().expect("it ends");
    let _ = program.wait();
}

#[cfg(not(target_os = "linux"))]
fn main() {}
