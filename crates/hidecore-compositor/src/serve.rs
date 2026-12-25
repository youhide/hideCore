use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use hidecore_desktop::handover::{self, Handover};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{SocketFlags, accept_with};
use smithay::reexports::wayland_server::Display;

use crate::app::{App, Program};
use crate::link::{self, Link};

/// How long it stays after the last program, for the next one.
const LINGER: Duration = Duration::from_secs(30);

/// Programs that may be connected at once.
const PROGRAMS: usize = 1024;

struct Programs {
    machine: Option<String>,
    socket: OwnedFd,
}

pub fn serve() -> Result<(), String> {
    let layouts = std::env::var_os("XKB_CONFIG_ROOT").ok_or("XKB_CONFIG_ROOT names no folder")?;
    let linger = std::env::var("HIDECORE_LINGER").ok();
    let linger = linger.and_then(|text| text.parse().ok());
    let linger = linger.map_or(LINGER, Duration::from_millis);
    let mut display: Display<App> = Display::new().map_err(|error| error.to_string())?;
    let app = &mut App::new(&display.handle(), &PathBuf::from(layouts))?;
    let mut listening: Vec<Programs> = Vec::new();
    let mut screen: Option<Link> = None;
    let mut empty_since = Some(Instant::now());
    loop {
        let has_programs = app.programs.load(Ordering::Relaxed) > 0;
        let is_empty = !has_programs && !listening.is_empty() && !app.screens.is_empty();
        empty_since = is_empty.then(|| empty_since.unwrap_or_else(Instant::now));
        let ends = empty_since.map(|since| since + linger);
        if ends.is_some_and(|ends| ends <= Instant::now()) {
            return Ok(());
        }
        display.flush_clients().map_err(|error| error.to_string())?;
        let ready = wait(&mut display, app, &listening, screen.as_ref(), ends)?;
        app.tick();
        if ready
            .screen
            .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
            && let Some(link) = &mut screen
            && let Err(error) = link.read(app)
        {
            eprintln!("hidecore-compositor: the screen: {error}");
            link::closed(app);
            screen = None;
        }
        if ready.programs {
            let dispatched = display.dispatch_clients(app);
            dispatched.map_err(|error| error.to_string())?;
        }
        if ready.screen.contains(PollFlags::OUT)
            && let Some(link) = &mut screen
            && let Err(error) = link.write(app)
        {
            eprintln!("hidecore-compositor: the screen: {error}");
            link::closed(app);
            screen = None;
        }
        for programs in ready.new.iter().map(|place| &listening[*place]) {
            welcome(app, programs);
        }
        if ready.agent {
            let said = handover::receive(rustix::stdio::stdin());
            match said.map_err(|error| format!("the agent: {error}"))? {
                None => return Ok(()),
                Some((Handover::Screen, Some(stream))) => {
                    if screen.take().is_some() {
                        link::closed(app);
                    }
                    let new = Link::new(stream);
                    screen = Some(new.map_err(|error| format!("the screen: {error}"))?);
                }
                Some((Handover::Programs { machine }, Some(socket))) => {
                    let set = rustix::io::ioctl_fionbio(&socket, true);
                    set.map_err(|error| format!("a socket: {error}"))?;
                    listening.push(Programs { machine, socket });
                }
                Some((Handover::Gone { machine }, _)) => {
                    listening.retain(|programs| programs.machine != machine);
                }
                Some(_) => return Err("the agent gave no socket".to_owned()),
            }
        }
    }
}

struct Ready {
    agent: bool,
    programs: bool,
    screen: PollFlags,
    /// Which sockets have somebody new.
    new: Vec<usize>,
}

fn wait(
    display: &mut Display<App>,
    app: &mut App,
    listening: &[Programs],
    screen: Option<&Link>,
    ends: Option<Instant>,
) -> Result<Ready, String> {
    let stdin = rustix::stdio::stdin();
    let programs = display.backend().poll_fd();
    let mut all = vec![
        PollFd::from_borrowed_fd(stdin, PollFlags::IN),
        PollFd::from_borrowed_fd(programs, PollFlags::IN),
    ];
    let wants = screen.map(|link| (link.stream(), link.wants(app)));
    all.extend(wants.map(|(stream, wants)| PollFd::new(stream, wants)));
    let own = all.len();
    // Nobody can be served before it is known what screens there are. Until then they wait.
    if !app.screens.is_empty() && app.programs.load(Ordering::Relaxed) < PROGRAMS {
        let sockets = listening.iter().map(|programs| &programs.socket);
        all.extend(sockets.map(|socket| PollFd::new(socket, PollFlags::IN)));
    }
    let until = [ends, app.tick].into_iter().flatten().min();
    let left = until.map(|until| until.saturating_duration_since(Instant::now()));
    let left = left.and_then(|left| Timespec::try_from(left).ok());
    match poll(&mut all, left.as_ref()) {
        Ok(_) | Err(Errno::INTR) => {}
        Err(error) => return Err(error.to_string()),
    }
    let is_ready = |all: &PollFd| !all.revents().is_empty();
    let new = all[own..].iter().enumerate();
    Ok(Ready {
        agent: is_ready(&all[0]),
        programs: is_ready(&all[1]),
        screen: all
            .get(2)
            .filter(|_| own == 3)
            .map_or(PollFlags::empty(), PollFd::revents),
        new: new
            .filter(|(_, one)| is_ready(one))
            .map(|(place, _)| place)
            .collect(),
    })
}

fn welcome(app: &mut App, programs: &Programs) {
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    // One at a time: the others are still there the next time around.
    if let Ok(stream) = accept_with(programs.socket.as_fd(), flags) {
        let program = Program::new(programs.machine.clone(), &app.programs);
        let inserted = app
            .display
            .insert_client(UnixStream::from(stream), Arc::new(program));
        if let Err(error) = inserted {
            eprintln!("hidecore-compositor: a program: {error}");
        }
    }
}
