//! Programs that do what no program should: none of them ends the compositor, or keeps it from the others.

#![cfg(target_os = "linux")]

mod program;
mod screen;

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use hidecore_desktop::handover;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use wayland_client::Proxy;
use wayland_client::protocol::wl_surface::WlSurface;

use program::{Own, Program};
use screen::Desk;

const LINGER: Duration = Duration::from_secs(60);

/// Numbers with no plan behind them, the same ones each time.
struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn below(&mut self, most: u32) -> u32 {
        self.next() % most
    }

    fn one_of(&mut self, from: &[u32]) -> u32 {
        from[self.below(u32::try_from(from.len()).unwrap()) as usize]
    }
}

/// A program that goes on all the time.
struct Good {
    program: Program,
    window: Own,
    number: u32,
    drawn: u32,
}

impl Good {
    fn new(desk: &mut Desk) -> Self {
        let mut program = Program::new(&desk.display());
        let window = program.window("good");
        program.draw(&window.surface, (32, 32), &[7; 4096]);
        let number = desk.wait_for_window();
        Self {
            program,
            window,
            number,
            drawn: 0,
        }
    }

    /// Draws something new, which comes. Returns how long that took.
    fn goes_on(&mut self, desk: &mut Desk) -> Duration {
        self.drawn += 1;
        let color = (0xff00_0000 | self.drawn).to_le_bytes();
        let pixels = color.repeat(1024);
        self.program.draw(&self.window.surface, (32, 32), &pixels);
        let number = self.number;
        let took = desk.until("the good one", |desk| {
            desk.windows[&number].canvas.pixels() == pixels
        });
        self.program.talk();
        took
    }
}

/// Speaks the protocol by hand.
struct Raw {
    stream: UnixStream,
    /// The next number for an object.
    next: u32,
    compositor: u32,
}

impl Raw {
    /// With all that the compositor offers, and a few surfaces.
    fn new(display: &Path) -> Self {
        let mut stream = UnixStream::connect(display).unwrap();
        // The registry is the second object, and the third says that it is all there.
        stream.write_all(&request(1, 1, &[2])).unwrap();
        stream.write_all(&request(1, 0, &[3])).unwrap();
        let mut came = Vec::new();
        let mut raw = Self {
            stream,
            next: 4,
            compositor: 0,
        };
        let mut offered = Vec::new();
        loop {
            let mut room = [0; 4096];
            let read = raw.stream.read(&mut room).unwrap();
            came.extend_from_slice(&room[..read]);
            let word = |bytes: &[u8]| u32::from_ne_bytes(bytes[..4].try_into().unwrap());
            while came.len() >= 8 && came.len() >= (word(&came[4..]) >> 16) as usize {
                let rest = came.split_off((word(&came[4..]) >> 16) as usize);
                let event = std::mem::replace(&mut came, rest);
                match word(&event) {
                    2 => offered.push(event[8..].to_vec()),
                    3 => {
                        for one in &offered {
                            // Its number, name and version, and what it is called from here on.
                            let mut words: Vec<u32> = one.chunks(4).map(word).collect();
                            if one[8..].starts_with(b"wl_compositor\0") {
                                raw.compositor = raw.next;
                            }
                            words.push(raw.next);
                            raw.next += 1;
                            raw.stream.write_all(&request(2, 0, &words)).unwrap();
                        }
                        return raw;
                    }
                    _ => {}
                }
            }
        }
    }
}

fn request(object: u32, code: u32, words: &[u32]) -> Vec<u8> {
    let long = u32::try_from(words.len() * 4 + 8).unwrap();
    let all = [object, long << 16 | code];
    let all = all.iter().chain(words);
    all.flat_map(|word| word.to_ne_bytes()).collect()
}

#[test]
fn rubbish_ends_only_who_sends_it() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    let mut random = Random(2_463_534_242);
    for _ in 0..200 {
        let mut stream = UnixStream::connect(desk.display()).unwrap();
        let bytes: Vec<u8> = (0..random.below(2000))
            .map(|_| random.next().to_le_bytes()[1])
            .collect();
        // It may be thrown out before all of it is there.
        let _ = stream.write_all(&bytes);
    }
    good.goes_on(&mut desk);
    // What is well formed goes further in.
    let mut said = 0;
    for _ in 0..3000 {
        let mut raw = Raw::new(&desk.display());
        for _ in 0..random.below(60) {
            let odd = [0, 1, 2, 3, 7, 64, 1 << 16, 1 << 31, (1 << 31) - 1, u32::MAX];
            let count = random.below(7);
            let mut words: Vec<u32> = (0..count).map(|_| random.one_of(&odd)).collect();
            // Many requests name a new object first.
            let is_new = !words.is_empty() && random.below(2) == 0;
            if is_new {
                words[0] = raw.next;
                if let Some(second) = words.get_mut(1) {
                    *second = 1 + random.below(raw.next);
                }
            }
            let object = 1 + random.below(raw.next);
            let message = request(object, random.below(14), &words);
            raw.next += u32::from(is_new);
            if raw.stream.write_all(&message).is_err() {
                break;
            }
            said += 1;
        }
        if random.below(100) == 0 {
            good.goes_on(&mut desk);
        }
    }
    good.goes_on(&mut desk);
    println!("{said} requests");
}

#[test]
fn numbers_without_measure_do_no_harm() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    let mut random = Random(88_172_645);
    let odd = [
        i32::MIN,
        -(1 << 30),
        -65,
        -1,
        0,
        1,
        2,
        63,
        1 << 30,
        i32::MAX,
    ];
    let mut thrown_out = 0;
    for _ in 0..300 {
        let mut any = || odd[random.below(10) as usize];
        let mut program = Program::new(&desk.display());
        let own = program.window("odd");
        let on = program.on(&own.surface, any(), any());
        let inner = on.data::<WlSurface>().unwrap().clone();
        for surface in [&inner, &own.surface] {
            surface.damage(any(), any(), any(), any());
            surface.damage_buffer(any(), any(), any(), any());
            // Beyond this it is an error by the protocol, and nothing more is seen of the rest.
            surface.set_buffer_scale([1, 2, 16, i32::MAX][any().rem_euclid(4) as usize]);
            let region = program.region(any(), any());
            region.add(any(), any(), any(), any());
            region.subtract(any(), any(), any(), any());
            surface.set_opaque_region(Some(&region));
            surface.set_input_region(Some(&region));
        }
        own.toplevel.set_min_size(any().max(0), any().max(0));
        let shell = &own.shell;
        shell.set_window_geometry(any(), any(), any().max(1), any().max(1));
        program.draw(&inner, (16, 16), &[9; 1024]);
        program.draw(&own.surface, (32, 32), &[200; 4096]);
        on.set_position(any(), any());
        own.surface.commit();
        thrown_out += u32::from(!program.try_talk());
        good.goes_on(&mut desk);
    }
    println!("{thrown_out} of 300 were thrown out");
}

#[test]
fn one_that_is_killed_halfway_takes_nobody_along() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    for round in 0..50 {
        let mut program = Program::new(&desk.display());
        let own = program.window("killed");
        let size = 2000 * 1000 * 4;
        let memory = program.memory(size);
        let buffer = program.buffer(&memory, (2000, 1000), 8000);
        own.surface.attach(Some(&buffer), 0, 0);
        own.surface.damage(0, 0, 2000, 1000);
        own.surface.commit();
        let mut stream = program.connection.backend().poll_fd().try_clone_to_owned();
        program.connection.flush().unwrap();
        if let Ok(stream) = &mut stream {
            // Half a request.
            let half = request(1, 0, &[99]);
            let mut stream = UnixStream::from(stream.try_clone().unwrap());
            stream.write_all(&half[..round % half.len()]).unwrap();
        }
        rustix::fs::ftruncate(&memory.file, 4096 * round as u64).unwrap();
        drop((stream, program));
        good.goes_on(&mut desk);
    }
    let shown = |desk: &Desk| desk.windows.values().filter(|one| !one.gone).count();
    desk.until("the end of all the others", |desk| shown(desk) == 1);
}

#[test]
fn one_that_never_stops_talking_keeps_nobody_waiting() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    let display = desk.display();
    let until = Instant::now() + Duration::from_secs(4);
    let talks = std::thread::spawn(move || {
        let mut raw = Raw::new(&display);
        let region = raw.next;
        let made = request(raw.compositor, 1, &[region]);
        raw.stream.write_all(&made).unwrap();
        let adds = request(region, 1, &[1, 1, 5, 5]).repeat(4000);
        let mut said = 0;
        while Instant::now() < until {
            raw.stream.write_all(&adds).unwrap();
            said += adds.len();
        }
        said
    });
    let (mut slowest, mut drawn) = (Duration::ZERO, 0);
    while !talks.is_finished() {
        let one = Instant::now();
        good.goes_on(&mut desk);
        slowest = slowest.max(one.elapsed());
        drawn += 1;
    }
    let said = talks.join().unwrap() >> 20;
    println!("beside {said} MB of requests: {drawn} pictures, the slowest after {slowest:?}");
    assert!(drawn > 20 && slowest < Duration::from_secs(1));
}

/// A name that is none is nothing that the library is ready for.
#[test]
fn a_wish_without_a_name() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    let mut raw = Raw::new(&desk.display());
    let bind = request(2, 0, &[1, 0, 1, raw.next]);
    raw.stream.write_all(&bind).unwrap();
    let mut rest = Vec::new();
    // It is told why, and then there is nothing more.
    let _ = raw.stream.read_to_end(&mut rest);
    let why = b"a wish without a name";
    assert!(rest.windows(why.len()).any(|part| part == why));
    good.goes_on(&mut desk);
}

/// Files that are for nothing would stay open here.
#[test]
fn files_for_nothing_are_not_kept() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    let mut program = Program::new(&desk.display());
    // Those that are for something are no matter, however many.
    for _ in 0..200 {
        let memory = program.memory(4096);
        memory.pool.destroy();
        program.talk();
    }
    let many: Vec<_> = (0..300).map(|_| program.memory(4096)).collect();
    program.talk();
    drop(many);
    let raw = Raw::new(&desk.display());
    let (file, _) = rustix::pipe::pipe().unwrap();
    let mut sent = 0;
    while sent < 5000 {
        let sync = request(1, 0, &[raw.next + sent]);
        let mut room = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut beside = rustix::net::SendAncillaryBuffer::new(&mut room);
        let files = [file.as_fd()];
        beside.push(rustix::net::SendAncillaryMessage::ScmRights(&files));
        let bytes = [std::io::IoSlice::new(&sync)];
        let flags = rustix::net::SendFlags::NOSIGNAL;
        if rustix::net::sendmsg(&raw.stream, &bytes, &mut beside, flags).is_err() {
            break;
        }
        sent += 1;
    }
    assert!(sent < 5000);
    good.goes_on(&mut desk);
}

#[test]
fn nobody_has_all_the_memory_or_all_the_windows() {
    // The files of all these programs are open here, too.
    let most = getrlimit(Resource::Nofile).maximum;
    let limit = Rlimit {
        current: most,
        maximum: most,
    };
    setrlimit(Resource::Nofile, limit).unwrap();
    let mut desk = Desk::with(1, |compositor, folder| {
        compositor.env("XKB_CONFIG_ROOT", folder.join("xkb"));
        // Half of it is for one.
        compositor.env("HIDECORE_ROOM", (64 << 20).to_string());
    });
    let mut good = Good::new(&mut desk);
    // 4 MB for each, and as much for what the screen has of it.
    let pixels = vec![1; 1024 * 1024 * 4];
    for _ in 0..3 {
        let mut greedy = Program::new(&desk.display());
        for window in 0..5 {
            let own = greedy.window("large");
            greedy.draw(&own.surface, (1024, 1024), &pixels);
            assert_eq!(greedy.try_talk(), window < 4, "window {window}");
        }
        good.goes_on(&mut desk);
    }
    // One that goes has what it had for others.
    let mut fair = Program::new(&desk.display());
    let own = fair.window("other sizes");
    for side in [1024, 1000, 1023, 900, 1024, 512] {
        let length = usize::try_from(side * side * 4).unwrap();
        fair.draw(&own.surface, (side, side), &pixels[..length]);
        fair.talk();
        good.goes_on(&mut desk);
    }
    // Memory without a picture in it, and surfaces without a window.
    let mut greedy = Program::new(&desk.display());
    let pools: Vec<_> = (0..600).map(|_| greedy.memory(4096)).collect();
    assert!(!greedy.try_talk());
    drop(pools);
    let mut greedy = Program::new(&desk.display());
    for _ in 0..1100 {
        greedy.surface();
    }
    assert!(!greedy.try_talk());
    let mut greedy = Program::new(&desk.display());
    let windows: Vec<_> = (0..200).map(|_| greedy.toplevel()).collect();
    greedy.talk();
    assert!(greedy.heard.is_closed);
    drop(windows);
    good.goes_on(&mut desk);
}

#[test]
fn surfaces_on_surfaces_on_surfaces() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    let mut program = Program::new(&desk.display());
    let own = program.window("deep");
    program.draw(&own.surface, (32, 32), &[200; 4096]);
    let mut last = own.surface.clone();
    for _ in 0..1000 {
        let on = program.on(&last, 1, 0);
        on.set_desync();
        last = on.data::<WlSurface>().unwrap().clone();
        program.draw(&last, (1, 1), &[255; 4]);
        program.talk();
    }
    own.surface.commit();
    program.talk();
    good.goes_on(&mut desk);
    drop(program);
    good.goes_on(&mut desk);
}

#[test]
fn only_memory_and_the_disk_are_read() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Good::new(&mut desk);
    for path in ["/proc/self/status", "/proc/version", "/sys/kernel/notes"] {
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut bad = Program::new(&desk.display());
        bad.share(file);
        assert!(!bad.try_talk(), "{path}");
    }
    good.goes_on(&mut desk);
}

#[test]
fn a_machine_that_may_no_more_has_none() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let own = program.window("one");
    program.draw(&own.surface, (32, 32), &[7; 4096]);
    let number = desk.wait_for_window();
    let machine = Some("work".to_owned());
    handover::send(desk.agent(), &handover::Handover::Gone { machine }, None).unwrap();
    desk.until("its window to go", |desk| desk.windows[&number].gone);
    assert!(!program.try_talk());
    let heard = [(); 2].map(|()| handover::heard(desk.agent()).unwrap().unwrap().programs);
    assert_eq!(heard, [1, 0]);
}

#[test]
fn the_agent_hears_who_is_connected() {
    let mut desk = Desk::new(1, LINGER);
    let one = Program::new(&desk.display());
    let two = Program::new(&desk.display());
    let heard = || {
        let said = handover::heard(desk.agent()).unwrap().unwrap();
        assert_eq!(said.machine.as_deref(), Some("work"));
        said.programs
    };
    assert_eq!([heard(), heard()], [1, 2]);
    drop(one);
    assert_eq!(heard(), 1);
    drop(two);
    assert_eq!(heard(), 0);
    desk.listen(Duration::ZERO);
}

/// What it gives up needs root to give up.
#[test]
fn it_has_nothing_of_its_own() {
    let is_root = rustix::process::geteuid().is_root();
    if !is_root && std::env::var_os("HIDECORE_MUST").is_none() {
        eprintln!("left out: only root can try it");
        return;
    }
    const USER: u32 = 64_321;
    let mut desk = Desk::with(1, |compositor, folder| {
        let place = folder.join("place");
        std::fs::create_dir(&place).unwrap();
        compositor.env("XKB_CONFIG_ROOT", "/");
        compositor.arg(USER.to_string()).arg(place);
    });
    let mut good = Good::new(&mut desk);
    // The layout of its keyboard comes from the screen, and needs no file.
    let number = good.number;
    desk.focus(Some(number), &[]);
    desk.press(30);
    while good.program.heard.keys.is_empty() {
        good.program.talk();
    }
    good.goes_on(&mut desk);
    // Nor is there a file for a program that is old enough to want one of its own.
    let mut old = Program::knows(&desk.display(), 5);
    old.talk();
    assert_eq!(old.heard.layouts.len(), 1);
    drop(old);
    let own = |name: &str| format!("/proc/{}/{name}", desk.compositor.id());
    for task in std::fs::read_dir(own("task")).unwrap() {
        let status = std::fs::read_to_string(task.unwrap().path().join("status")).unwrap();
        let line = |name: &str| {
            let mut lines = status.lines();
            let line = lines.find_map(|line| line.strip_prefix(name)).unwrap();
            line.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let user = [USER; 4].map(|user| user.to_string()).join(" ");
        assert_eq!([line("Uid:"), line("Gid:")], [user.clone(), user]);
        assert_eq!(line("Groups:"), "");
        for held in ["CapInh:", "CapPrm:", "CapEff:", "CapAmb:"] {
            assert_eq!(line(held), "0000000000000000", "{held}");
        }
        assert_eq!(line("NoNewPrivs:"), "1");
    }
    let net = |path: &str| std::fs::read_link(path).unwrap();
    assert_ne!(net(&own("ns/net")), net("/proc/self/ns/net"));
    let root = own("root");
    let root = std::fs::read_link(root).unwrap();
    assert_eq!(root, desk.folder.path().join("place"));
}
