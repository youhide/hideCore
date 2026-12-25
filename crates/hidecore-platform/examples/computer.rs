//! Runs a computer from a disk that has a system on it, in a window (ADR 0042).
//!
//! `cargo run -p hidecore-platform --example computer -- DISK FOLDER [--sharp]`
//!
//! Lines on its input: `show`, `hide`, `off` (the power button) and `cut` (the plug).

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    use hidecore_platform::macos::computer::{Computer, Remote, run};
    use hidecore_platform::macos::{Disk, DiskSync};

    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let is_sharp = args.iter().any(|arg| arg == "--sharp");
    args.retain(|arg| arg != "--sharp");
    let [disk, folder] = &args[..] else {
        return Err("computer DISK FOLDER [--sharp]".into());
    };
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let computer = Computer {
        name: "hideOS".into(),
        cpus: 4,
        memory: 4 << 30,
        disks: vec![Disk {
            path: disk.into(),
            read_only: false,
            sync: DiskSync::Fsync,
        }],
        shares: Vec::new(),
        ports: Vec::new(),
        folder: folder.into(),
        screen: (1440, 900),
        is_sharp,
        is_shown: true,
    };
    std::thread::spawn(|| {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            match line.trim() {
                "show" => Remote.show(),
                "hide" => Remote.hide(),
                "off" => Remote.turn_off(),
                "cut" => Remote.cut(),
                other => eprintln!("what is {other}?"),
            }
        }
    });
    let begun = std::time::Instant::now();
    run(&computer, move |event| {
        println!("{:.1} s  {event:?}", begun.elapsed().as_secs_f32());
    })
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("only on a Mac");
}
