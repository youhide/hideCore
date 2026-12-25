use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use hidecore_desktop::handover::{self, Connected, Handover};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{SocketFlags, accept_with};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, Display};

use crate::app::{App, Program, program};
use crate::confine;
use crate::limits::{Room, throw_out};
use crate::line::{Heard, Line};
use crate::link::{self, Link};

/// How long it stays after the last program, for the next one.
const LINGER: Duration = Duration::from_secs(30);

/// Programs that may be connected at once, and those of one machine or of all containers.
const PROGRAMS: usize = 1024;
const OF_ONE: usize = PROGRAMS / 2;

/// A socket that programs connect to.
struct Door {
    machine: Option<String>,
    socket: OwnedFd,
    /// How many programs the agent was told of.
    told: usize,
    /// Nobody comes from there any more.
    is_gone: bool,
}

struct Connection {
    client: Client,
    machine: Option<String>,
    line: Line,
}

/// With a user and a folder it has nothing but these from the first program on.
pub fn serve(mut arguments: impl Iterator<Item = String>) -> Result<(), String> {
    let user = match (arguments.next(), arguments.next()) {
        (Some(user), Some(folder)) => {
            let entered = confine::enter(folder.as_ref());
            entered.map_err(|error| format!("{folder}: {error}"))?;
            Some(user.parse().map_err(|_| "the user is no number")?)
        }
        _ => None,
    };
    let layouts = std::env::var_os("XKB_CONFIG_ROOT").ok_or("XKB_CONFIG_ROOT names no folder")?;
    // For the tests.
    let said = |name| std::env::var(name).ok()?.parse::<u64>().ok();
    let linger = said("HIDECORE_LINGER").map_or(LINGER, Duration::from_millis);
    let room = Room::new(said("HIDECORE_ROOM").and_then(|room| usize::try_from(room).ok()));
    let display: Display<App> = Display::new().map_err(|error| error.to_string())?;
    let app = App::new(&display.handle(), &PathBuf::from(layouts), room)?;
    let limited = confine::have_many_files();
    limited.map_err(|error| format!("the limit of files: {error}"))?;
    if let Some(user) = user {
        let became = confine::become_user(user);
        became.map_err(|error| format!("the user {user}: {error}"))?;
    }
    let mut server = Server {
        display,
        app,
        doors: Vec::new(),
        connections: Vec::new(),
        screen: None,
    };
    let mut empty_since = Some(Instant::now());
    loop {
        let is_empty = server.connections.is_empty()
            && !server.doors.is_empty()
            && !server.app.screens.is_empty();
        empty_since = is_empty.then(|| empty_since.unwrap_or_else(Instant::now));
        let ends = empty_since.map(|since| since + linger);
        if ends.is_some_and(|ends| ends <= Instant::now()) || !server.turn(ends)? {
            return Ok(());
        }
    }
}

struct Server {
    display: Display<App>,
    app: App,
    doors: Vec<Door>,
    connections: Vec<Connection>,
    screen: Option<Link>,
}

/// A program has something to say, or there is something for it.
#[derive(Clone, Copy)]
enum Does {
    Say,
    Listen,
}

/// What there is to do.
struct Ready {
    agent: bool,
    screen: PollFlags,
    connections: Vec<(ClientId, Does)>,
    doors: Vec<usize>,
    clipboard: Vec<bool>,
}

impl Server {
    /// Waits for something, until `ends` at the latest, and sees to it. `false`: the agent has ended.
    fn turn(&mut self, ends: Option<Instant>) -> Result<bool, String> {
        // One that cannot be written to is that program's matter.
        let _ = self.display.flush_clients();
        let ready = self.wait(ends)?;
        self.app.tick();
        self.app.clipboard.serve(&ready.clipboard);
        if ready.agent && !self.take()? {
            return Ok(false);
        }
        let reads = PollFlags::IN | PollFlags::HUP | PollFlags::ERR;
        if ready.screen.intersects(reads) {
            self.with_screen(Link::read);
        }
        for (id, does) in ready.connections {
            match does {
                Does::Say => self.hear(&id),
                Does::Listen => self.answer(&id),
            }
        }
        self.app.copies();
        if ready.screen.contains(PollFlags::OUT) {
            self.with_screen(Link::write);
        }
        self.see_off();
        for door in ready.doors {
            self.welcome(door);
        }
        self.report()?;
        Ok(true)
    }

    fn with_screen(&mut self, does: impl FnOnce(&mut Link, &mut App) -> Result<(), String>) {
        if let Some(link) = &mut self.screen
            && let Err(error) = does(link, &mut self.app)
        {
            if !error.is_empty() {
                eprintln!("hidecore-compositor: the screen: {error}");
            }
            link::closed(&mut self.app);
            self.screen = None;
        }
    }

    /// Hears one piece of what a program says: then it is the next one's turn.
    fn hear(&mut self, id: &ClientId) {
        let mut connections = self.connections.iter_mut();
        let Some(one) = connections.find(|one| one.client.id() == *id) else {
            return;
        };
        let handle = self.display.handle();
        match one.line.listen() {
            Heard::Nothing => return,
            Heard::Something => {}
            Heard::End => one.line.end(),
            Heard::Wrong(why) => throw_out(&one.client, &handle, why),
        }
        // An error is that program's end, or that it had nothing to say.
        let backend = self.display.backend();
        let _ = backend.dispatch_single_client(&mut self.app, id.clone());
        let asked = program(&one.client).taken.files.load(Ordering::Relaxed);
        if one.line.has_too_many_files(asked) {
            throw_out(&one.client, &handle, "files that nothing asked for");
        }
    }

    fn answer(&mut self, id: &ClientId) {
        let mut connections = self.connections.iter_mut();
        if let Some(one) = connections.find(|one| one.client.id() == *id)
            && one.line.answer().is_err()
        {
            one.line.end();
            let backend = self.display.backend();
            let _ = backend.dispatch_single_client(&mut self.app, id.clone());
        }
    }

    /// Lets go of the programs that left, or were thrown out.
    fn see_off(&mut self) {
        let mut there = Vec::new();
        let backend = self.display.backend();
        for one in &self.connections {
            if program(&one.client).taken.why.get().is_some() {
                let _ = backend.dispatch_single_client(&mut self.app, one.client.id());
            }
        }
        backend.handle().with_all_clients(|id| there.push(id));
        if there.len() == self.connections.len() {
            return;
        }
        let gone = |one: &mut Connection| !there.contains(&one.client.id());
        for mut one in self.connections.extract_if(.., gone) {
            // The library forgets it only when it is asked for one.
            let _ = backend.dispatch_single_client(&mut self.app, one.client.id());
            let _ = one.line.answer();
            if let Some(why) = program(&one.client).taken.why.get() {
                one.line.say_why(why);
            }
        }
    }

    fn has(&self, machine: Option<&String>) -> usize {
        let own = self.connections.iter();
        own.filter(|one| one.machine.as_ref() == machine).count()
    }

    fn welcome(&mut self, door: usize) {
        let door = &self.doors[door];
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        // One at a time: the others are still there the next time around.
        let Ok(stream) = accept_with(door.socket.as_fd(), flags) else {
            return;
        };
        let machine = door.machine.clone();
        let connection = Line::new(stream).and_then(|(line, library)| {
            let program = Arc::new(Program::new(machine.clone()));
            let client = self.display.handle().insert_client(library, program)?;
            Ok(Connection {
                client,
                machine,
                line,
            })
        });
        match connection {
            Ok(connection) => self.connections.push(connection),
            Err(error) => eprintln!("hidecore-compositor: a program: {error}"),
        }
    }

    /// Tells the agent who is connected.
    fn report(&mut self) -> Result<(), String> {
        for place in 0..self.doors.len() {
            let now = self.has(self.doors[place].machine.as_ref());
            let door = &mut self.doors[place];
            if door.told == now {
                continue;
            }
            let what = Connected {
                machine: door.machine.clone(),
                programs: u32::try_from(now).expect("there are not many"),
            };
            match handover::report(rustix::stdio::stdin(), &what) {
                Ok(()) => door.told = now,
                // It has much to read, and is told the next time around.
                Err(Errno::AGAIN) => {}
                Err(error) => return Err(format!("the agent: {error}")),
            }
        }
        self.doors.retain(|door| !door.is_gone || door.told > 0);
        Ok(())
    }

    /// Takes what the agent gives. `false`: it has ended.
    fn take(&mut self) -> Result<bool, String> {
        let said = handover::receive(rustix::stdio::stdin());
        match said.map_err(|error| format!("the agent: {error}"))? {
            None => return Ok(false),
            Some((Handover::Screen, Some(stream))) => {
                if self.screen.take().is_some() {
                    link::closed(&mut self.app);
                }
                let new = Link::new(stream);
                self.screen = Some(new.map_err(|error| format!("the screen: {error}"))?);
            }
            Some((Handover::Programs { machine }, Some(socket))) => {
                let set = rustix::io::ioctl_fionbio(&socket, true);
                set.map_err(|error| format!("a socket: {error}"))?;
                self.doors.push(Door {
                    machine,
                    socket,
                    told: 0,
                    is_gone: false,
                });
            }
            Some((Handover::Gone { machine }, _)) => {
                let doors = self.doors.iter_mut();
                for door in doors.filter(|door| door.machine == machine) {
                    door.is_gone = true;
                }
                let handle = self.display.handle();
                let own = self.connections.iter();
                for one in own.filter(|one| one.machine == machine) {
                    throw_out(&one.client, &handle, "it may not open windows any more");
                }
            }
            Some(_) => return Err("the agent gave no socket".to_owned()),
        }
        Ok(true)
    }

    fn wait(&mut self, ends: Option<Instant>) -> Result<Ready, String> {
        let wants = match &self.screen {
            Some(link) => link.wants(&mut self.app),
            None => PollFlags::empty(),
        };
        let mut all = vec![PollFd::from_borrowed_fd(
            rustix::stdio::stdin(),
            PollFlags::IN,
        )];
        let screen = self.screen.iter();
        all.extend(screen.map(|link| PollFd::new(link.stream(), wants)));
        let own = all.len();
        let lines = self.connections.iter();
        let lines: Vec<_> = lines
            .flat_map(|one| [(one, Does::Say), (one, Does::Listen)])
            .collect();
        all.extend(
            lines
                .iter()
                .map(|(one, does)| match (does, one.line.is_full()) {
                    (Does::Say, _) => PollFd::from_borrowed_fd(one.line.program(), PollFlags::IN),
                    // It has to take what it was told before.
                    (Does::Listen, true) => {
                        PollFd::from_borrowed_fd(one.line.program(), PollFlags::OUT)
                    }
                    (Does::Listen, false) => {
                        PollFd::from_borrowed_fd(one.line.library(), PollFlags::IN)
                    }
                }),
        );
        // Nobody new can be served before it is known what screens there are. Until then they wait.
        let has_room = self.connections.len() < PROGRAMS && !self.app.screens.is_empty();
        let doors = self.doors.iter().enumerate();
        let open: Vec<_> = doors
            .filter(|(_, door)| {
                has_room && !door.is_gone && self.has(door.machine.as_ref()) < OF_ONE
            })
            .collect();
        all.extend(
            open.iter()
                .map(|(_, door)| PollFd::new(&door.socket, PollFlags::IN)),
        );
        let before_clipboard = all.len();
        all.extend(self.app.clipboard.files());
        let until = [ends, self.app.tick, self.app.clipboard.until()]
            .into_iter()
            .flatten()
            .min();
        let left = until.map(|until| until.saturating_duration_since(Instant::now()));
        let left = left.and_then(|left| Timespec::try_from(left).ok());
        match poll(&mut all, left.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.to_string()),
        }
        let is_ready = |one: &PollFd| !one.revents().is_empty();
        let (all, clipboard) = all.split_at(before_clipboard);
        let (connections, doors) = all[own..].split_at(lines.len());
        let connections = connections.iter().zip(&lines);
        let doors = doors.iter().zip(&open);
        Ok(Ready {
            agent: is_ready(&all[0]),
            screen: match own {
                1 => PollFlags::empty(),
                _ => all[1].revents(),
            },
            connections: connections
                .filter(|(one, _)| is_ready(one))
                .map(|(_, (one, does))| (one.client.id(), *does))
                .collect(),
            doors: doors
                .filter(|(one, _)| is_ready(one))
                .map(|(_, (place, _))| *place)
                .collect(),
            clipboard: clipboard.iter().map(is_ready).collect(),
        })
    }
}
