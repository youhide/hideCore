//! This computer's serial ports, for Linux (ADR 0046): what is plugged in, what the user gave to
//! Linux, and the USB adapters that hideCore makes up there in their place.
//!
//! A port is opened only while a program in Linux has it open, so that the programs of this
//! computer can have it for the rest of the time.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::convert::Infallible;
use std::io;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hidecore_client::config;
use hidecore_core::config::UsbConfig;
use hidecore_core::guest::{STREAM_PORT, StreamTarget};
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;
use hidecore_core::usb::{At, Device};
use hidecore_usb::made_up::MadeUp;
use hidecore_usb::{Identity, Port, SPEED, Settings, serve};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::engine::{Backend, Engine};
use crate::ports;

#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
mod serial;

/// Names made-up ports that are "plugged in", for a trial without a board: `echo`, `endless` and
/// `stuck`, with commas.
const TRY: &str = "HIDECORE_TRY_USB";

/// The most that is between the adapter and the tunnel to the guest.
const BETWEEN: usize = 16 << 10;

/// How often it is looked whether something was plugged in or pulled out: at the names in `/dev`,
/// and only while the user wants this.
const LOOK: Duration = Duration::from_secs(2);

/// How long after Linux lost a port it has it again. Not at once: another program of this
/// computer's may have it.
const AGAIN: Duration = Duration::from_secs(5);

/// What the user wants of it, as `config.toml` says.
pub struct Ports {
    paths: Paths,
    wanted: watch::Sender<UsbConfig>,
    /// The file is changed by one at a time.
    turn: Mutex<()>,
}

impl Ports {
    pub fn new(paths: Paths, wanted: UsbConfig) -> Self {
        Self {
            paths,
            wanted: watch::Sender::new(wanted),
            turn: Mutex::default(),
        }
    }

    /// Turns it on or off, for good. What was given stays so.
    pub async fn want<B: Backend>(&self, engine: &Engine<B>, on: bool) -> io::Result<()> {
        if on && !engine.usb().borrow().can {
            return Err(io::Error::other(
                "only on a Mac can a serial port be given to Linux by hideCore",
            ));
        }
        let _turn = self.turn.lock().await;
        let change = config::Change::Usb(on.then_some(true));
        self.change(engine, change, |wanted| wanted.enabled = on)
            .await
    }

    /// Gives what has this ID to Linux, or takes it back.
    pub async fn give<B: Backend>(
        &self,
        engine: &Engine<B>,
        id: String,
        given: bool,
    ) -> io::Result<()> {
        let _turn = self.turn.lock().await;
        let mut all = self.wanted.borrow().given.clone();
        all.retain(|one| *one != id);
        if given {
            let is_there = |device: &Device| device.id == id;
            if !engine.usb().borrow().devices.iter().any(is_there) {
                return Err(io::Error::other(format!("nothing is plugged in as {id}")));
            }
            all.push(id);
        }
        let list = (!all.is_empty()).then(|| all.clone());
        self.change(engine, config::Change::UsbGiven(list), |wanted| {
            wanted.given = all;
        })
        .await
    }

    async fn change<B: Backend>(
        &self,
        engine: &Engine<B>,
        change: config::Change,
        now: impl FnOnce(&mut UsbConfig),
    ) -> io::Result<()> {
        let paths = self.paths.clone();
        let written = tokio::task::spawn_blocking(move || {
            let (_, before) = config::check(&paths)?;
            config::change(&paths, &change).map_err(io::Error::other)?;
            let (_, now) = config::check(&paths)?;
            io::Result::Ok((before, now))
        });
        let (before, after) = written.await.map_err(io::Error::other)??;
        engine.config_is_now(&before, after);
        self.wanted.send_modify(now);
        Ok(())
    }
}

/// A port that is plugged in.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Found {
    id: String,
    /// Its name in Linux.
    link: String,
    who: Identity,
    behind: Behind,
}

/// What is there when it is opened.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Behind {
    MadeUp(MadeUp),
    File(PathBuf),
}

/// Gives each its ID and its name in Linux. Sorted by where they are, so that of two that say the
/// same of themselves always the same one is the first.
fn named(ports: Vec<(Identity, Behind)>) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    for (who, behind) in ports {
        let plain = who.link();
        let same = found.iter().filter(|one| one.who.link() == plain).count();
        let link = match same {
            0 => plain.clone(),
            same => format!("{plain}-{}", same + 1),
        };
        // One without a number of its own is known by where it is plugged in, or a second one of
        // its kind would go to Linux in its place.
        let id = match &behind {
            Behind::File(file) if same > 0 || who.serial.trim().is_empty() => {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                format!("{plain} {name}")
            }
            _ => plain,
        };
        found.push(Found {
            id,
            link,
            who,
            behind,
        });
    }
    found
}

/// The made-up ports that a trial wants.
fn made_up() -> Vec<MadeUp> {
    let Ok(names) = std::env::var(TRY) else {
        return Vec::new();
    };
    let ports = names.split(',').filter_map(|name| match name.parse() {
        Ok(port) => Some(port),
        Err(error) => {
            log!("{TRY}: {error}");
            None
        }
    });
    ports.collect()
}

/// The names of the computer's ports, which say when it is worth to look closer.
#[cfg(target_os = "macos")]
fn names() -> io::Result<Vec<PathBuf>> {
    serial::names(Path::new("/dev"))
}

#[cfg(target_os = "macos")]
fn plugged_in() -> io::Result<Vec<(Identity, PathBuf)>> {
    serial::plugged_in()
}

/// On Linux a container has the device itself, and on Windows this is not built yet.
#[cfg(not(target_os = "macos"))]
fn names() -> io::Result<Vec<PathBuf>> {
    Ok(Vec::new())
}

#[cfg(not(target_os = "macos"))]
fn plugged_in() -> io::Result<Vec<(Identity, PathBuf)>> {
    Ok(Vec::new())
}

/// Lists what is plugged in and has Linux have what was given, for as long as the daemon runs.
pub async fn keep<B: Backend>(engine: Arc<Engine<B>>, ports: Arc<Ports>) {
    let made_up = made_up();
    if !made_up.is_empty() {
        log!("USB: for a trial there are the made-up ports {made_up:?} ({TRY})");
    }
    let can = cfg!(target_os = "macos") || !made_up.is_empty();
    engine.note_usb(|usb| usb.can = can);
    if !can {
        return;
    }
    let mut wanted = ports.wanted.subscribe();
    let mut names_before = None;
    let mut found = Vec::new();
    let mut lent = BTreeMap::new();
    loop {
        let now = wanted.borrow_and_update().clone();
        if now.enabled {
            let before = names_before.take();
            let looked = tokio::task::spawn_blocking(move || look(before)).await;
            match looked.map_err(io::Error::other).flatten() {
                Ok((names, plugged_in)) => {
                    names_before = Some(names);
                    if let Some(plugged_in) = plugged_in {
                        let files = plugged_in.into_iter();
                        let files = files.map(|(who, file)| (who, Behind::File(file)));
                        let made_up = made_up.iter();
                        let made_up = made_up.map(|port| (port.identity(), Behind::MadeUp(*port)));
                        found = named(made_up.chain(files).collect());
                    }
                }
                Err(error) => log!("USB: what is plugged in: {error}"),
            }
        } else {
            names_before = None;
            found.clear();
        }
        lend_what_is_given(&engine, &now, &found, &mut lent).await;
        tokio::select! {
            changed = wanted.changed() => if changed.is_err() {
                return;
            },
            () = tokio::time::sleep(LOOK), if now.enabled => {}
        }
    }
}

/// What is plugged in, if the names are others than `before`.
#[expect(clippy::type_complexity)]
fn look(
    before: Option<Vec<PathBuf>>,
) -> io::Result<(Vec<PathBuf>, Option<Vec<(Identity, PathBuf)>>)> {
    let names = names()?;
    let plugged_in = match before.as_ref() == Some(&names) {
        true => None,
        false => Some(plugged_in()?),
    };
    Ok((names, plugged_in))
}

/// Those that Linux is to have, each with who sees to it.
type Lent = BTreeMap<String, (Found, JoinHandle<()>)>;

async fn lend_what_is_given<B: Backend>(
    engine: &Arc<Engine<B>>,
    wanted: &UsbConfig,
    found: &[Found],
    lent: &mut Lent,
) {
    let is_given = |id: &String| wanted.enabled && wanted.given.contains(id);
    let is_right = |id: &String, one: &Found| is_given(id) && found.contains(one);
    for (_, (_, task)) in lent.extract_if(.., |id, (one, _)| !is_right(id, one)) {
        task.abort();
        // Until it is over, or it may still say how it goes.
        let _ = task.await;
    }
    engine.note_usb(|usb| {
        usb.wanted = wanted.enabled;
        let before = std::mem::take(&mut usb.devices);
        let device = |one: &Found| {
            let old = before.iter().find(|device| device.id == one.id);
            let old = old.filter(|_| lent.contains_key(&one.id));
            Device {
                id: one.id.clone(),
                link: Some(one.link.clone()),
                name: one.who.name.clone(),
                maker: one.who.maker.clone(),
                serial: one.who.serial.clone(),
                vendor: one.who.vendor,
                product: one.who.product,
                file: match &one.behind {
                    Behind::File(file) => Some(file.display().to_string()),
                    Behind::MadeUp(port) => Some(format!("made up: {}", port.identity().serial)),
                },
                given: is_given(&one.id),
                at: old.map(|old| old.at.clone()).unwrap_or_default(),
                trouble: old.and_then(|old| old.trouble.clone()),
            }
        };
        usb.devices = found.iter().map(device).collect();
        if !wanted.enabled {
            return;
        }
        // The user can take these back too.
        let away = wanted.given.iter();
        let away = away.filter(|id| !found.iter().any(|one| one.id == **id));
        usb.devices.extend(away.map(|id| Device {
            id: id.clone(),
            link: None,
            name: id.clone(),
            maker: String::new(),
            serial: String::new(),
            vendor: 0,
            product: 0,
            file: None,
            given: true,
            at: At::Here,
            trouble: None,
        }));
    });
    for one in found.iter().filter(|one| is_given(&one.id)) {
        if let Entry::Vacant(place) = lent.entry(one.id.clone()) {
            let task = tokio::spawn(lend(engine.clone(), one.clone()));
            place.insert((one.clone(), task));
        }
    }
}

/// Has Linux have it whenever Linux runs. The VM is not started for it, but it does not go to
/// sleep while it has it.
async fn lend<B: Backend>(engine: Arc<Engine<B>>, one: Found) {
    let mut state = engine.state();
    while state
        .wait_for(|state| *state == EngineState::Running)
        .await
        .is_ok()
    {
        let given = match &one.behind {
            Behind::MadeUp(port) => give(&engine, &one, *port).await,
            #[cfg(target_os = "macos")]
            Behind::File(file) => give(&engine, &one, serial::Serial::new(file.clone())).await,
            #[cfg(not(target_os = "macos"))]
            Behind::File(_) => Ok(()),
        };
        // The end of Linux is no fault of the port's.
        let trouble = given.err().filter(|_| state.borrow().is_up());
        note(&engine, &one.id, |device| {
            device.at = At::Here;
            if let Some(error) = trouble.map(|error| error.to_string()) {
                // It may stay so for days.
                if device.trouble.as_ref() != Some(&error) {
                    log!("USB: {}: {error}", one.id);
                }
                device.trouble = Some(error);
            }
        });
        tokio::time::sleep(AGAIN).await;
    }
}

fn note<B: Backend>(engine: &Engine<B>, id: &str, change: impl FnOnce(&mut Device)) {
    engine.note_usb(|usb| {
        if let Some(device) = usb.devices.iter_mut().find(|device| device.id == id) {
            change(device);
        }
    });
}

/// Is a serial adapter for Linux, until either side ends it.
async fn give<B: Backend, P: Port>(
    engine: &Arc<Engine<B>>,
    one: &Found,
    port: P,
) -> io::Result<()> {
    let Some(guest) = engine.connect_running(STREAM_PORT).await? else {
        return Ok(());
    };
    // It may be before this hears that Linux has the port.
    let opened = Arc::new(AtomicBool::new(false));
    let port = Watched {
        port,
        tell: {
            let (engine, id, opened) = (engine.clone(), one.id.clone(), opened.clone());
            move |is_open| {
                opened.store(is_open, Ordering::Relaxed);
                note(&engine, &id, |device| {
                    if let At::Linux { open } = &mut device.at {
                        *open = is_open;
                    }
                    if is_open {
                        device.trouble = None;
                    }
                });
            }
        },
    };
    let there = async {
        let _activity = engine.activity();
        if is_there(engine, &one.link).await {
            note(engine, &one.id, |device| {
                let open = opened.load(Ordering::Relaxed);
                device.at = At::Linux { open };
            });
        }
        std::future::pending().await
    };
    across(guest, &one.who, &one.link, port, there).await
}

/// Waits until a program in Linux can open the port of this name. Where none comes, the agent ends
/// the adapter's own stream, and says why there.
async fn is_there<B: Backend>(engine: &Engine<B>, link: &str) -> bool {
    let Ok(Some(guest)) = engine.connect_running(STREAM_PORT).await else {
        return false;
    };
    let name = link.to_owned();
    let answer = ports::ask_for(guest, StreamTarget::UsbThere { name }).await;
    matches!(answer, Ok(Ok(_)))
}

/// A port, and who wants to know whether a program in Linux has it open.
struct Watched<P, T> {
    port: P,
    tell: T,
}

impl<P: Port, T: FnMut(bool) + Send + 'static> Port for Watched<P, T> {
    type Line = P::Line;

    fn open(&mut self, settings: &Settings) -> io::Result<P::Line> {
        let line = self.port.open(settings)?;
        (self.tell)(true);
        Ok(line)
    }

    fn set(&mut self, settings: &Settings) -> io::Result<()> {
        self.port.set(settings)
    }

    fn hold(&mut self, down: bool) -> io::Result<()> {
        self.port.hold(down)
    }

    fn close(&mut self) {
        self.port.close();
        (self.tell)(false);
    }
}

/// The same over a connection to the guest's agent. `meanwhile`
/// begins when Linux takes it.
async fn across(
    guest: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    who: &Identity,
    link: &str,
    port: impl Port,
    meanwhile: impl Future<Output = Infallible>,
) -> io::Result<()> {
    let target = StreamTarget::UsbSerial {
        speed: SPEED,
        name: link.to_owned(),
    };
    let tunnel = ports::ask_for(guest, target)
        .await?
        .map_err(io::Error::other)?;
    let (ours, theirs) = tokio::io::duplex(BETWEEN);
    // Whichever ends first ends the other, by what it leaves closed.
    let both = async {
        tokio::join!(hidecore_stream::relay(theirs, tunnel), async {
            serve(ours, who, port).await
        })
    };
    let (carried, served) = tokio::select! {
        ended = both => ended,
        never = meanwhile => match never {},
    };
    served.and(ports::finished(carried))
}

#[cfg(test)]
mod tests {
    use hidecore_core::guest::AgentMessage;
    use hidecore_core::protocol::{FrameDecoder, encode};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    use super::*;
    use crate::engine::tests::FakeBackend;

    fn who(vendor: u16, name: &str, serial: &str) -> Identity {
        Identity {
            vendor,
            product: 0x7523,
            maker: String::new(),
            name: name.to_owned(),
            serial: serial.to_owned(),
            interface: 0,
        }
    }

    #[test]
    fn each_port_has_an_id_that_stays() {
        let file = |name: &str| Behind::File(format!("/dev/{name}").into());
        let found = named(vec![
            (who(0x1a86, "USB Serial", ""), file("cu.usbserial-10")),
            (who(0x1a86, "USB Serial", ""), file("cu.usbserial-20")),
            (who(0x2341, "Uno", "7543"), file("cu.usbmodem1")),
            // Not every maker gives each its own number.
            (who(0x2341, "Uno", "7543"), file("cu.usbmodem2")),
        ]);
        let ids: Vec<_> = found.iter().map(|one| (&*one.id, &*one.link)).collect();
        let ch340 = "usb-1a86_USB_Serial-if00-port0";
        assert_eq!(
            ids,
            [
                (&*format!("{ch340} cu.usbserial-10"), ch340),
                (&*format!("{ch340} cu.usbserial-20"), &*format!("{ch340}-2")),
                ("usb-2341_Uno_7543-if00", "usb-2341_Uno_7543-if00"),
                (
                    "usb-2341_Uno_7543-if00 cu.usbmodem2",
                    "usb-2341_Uno_7543-if00-2"
                ),
            ]
        );
    }

    type Fake = Engine<Arc<FakeBackend>>;

    fn made_up_ports() -> Vec<Found> {
        let ports = [MadeUp::Echo, MadeUp::Stuck];
        named(
            ports
                .map(|port| (port.identity(), Behind::MadeUp(port)))
                .into(),
        )
    }

    async fn until(engine: &Fake, what: impl FnMut(&hidecore_core::usb::Usb) -> bool) {
        let mut usb = engine.usb();
        let came = tokio::time::timeout(Duration::from_secs(10), usb.wait_for(what)).await;
        came.expect("in time").unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn linux_has_what_was_given_while_it_runs() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let found = made_up_ports();
        let mut lent = Lent::new();
        let mut wanted = UsbConfig {
            enabled: true,
            given: vec![found[0].id.clone(), "usb-Gone-if00".into()],
        };
        lend_what_is_given(&engine, &wanted, &found, &mut lent).await;
        let now = engine.status().usb;
        let given: Vec<_> = now.devices.iter().map(|one| one.given).collect();
        assert_eq!(given, [true, false, true]);
        assert_eq!(now.devices[2].file, None, "it is not plugged in");
        // The VM is not started for it.
        assert_eq!(engine.status().state, EngineState::Stopped);
        assert_eq!(now.devices[0].at, At::Here);

        engine.machine().await.unwrap();
        until(&engine, |usb| usb.devices[0].there().is_some()).await;
        let now = engine.status().usb;
        let link = format!("{}/{}", hidecore_core::usb::NAMES, found[0].link);
        assert_eq!(now.devices[0].there(), Some(link));
        assert_eq!(now.devices[1].at, At::Here, "nobody gave it");
        assert_eq!(engine.quiet_for(), None, "it does not go to sleep");
        // Looked at again, it stays.
        lend_what_is_given(&engine, &wanted, &found, &mut lent).await;
        assert!(engine.status().usb.devices[0].there().is_some());

        wanted.given.clear();
        lend_what_is_given(&engine, &wanted, &found, &mut lent).await;
        let now = engine.status().usb;
        assert_eq!((now.devices.len(), &now.devices[0].at), (2, &At::Here));
        assert!(engine.quiet_for().is_some(), "it may sleep again");

        // Pulled out.
        wanted.given.push(found[1].id.clone());
        lend_what_is_given(&engine, &wanted, &found, &mut lent).await;
        until(&engine, |usb| usb.devices[1].there().is_some()).await;
        lend_what_is_given(&engine, &wanted, &found[..1], &mut lent).await;
        let now = engine.status().usb;
        assert_eq!(
            (&now.devices[1].at, &now.devices[1].file),
            (&At::Here, &None)
        );
        assert!(lent.is_empty());
    }

    #[tokio::test]
    async fn what_is_wanted_is_kept_in_the_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let ports = Ports::new(paths.clone(), UsbConfig::default());
        let error = ports.want(&engine, true).await.unwrap_err();
        assert!(error.to_string().starts_with("only on a Mac"), "{error}");
        engine.note_usb(|usb| usb.can = true);
        ports.want(&engine, true).await.unwrap();
        let error = ports.give(&engine, "usb-A-if00".into(), true).await;
        assert!(error.is_err(), "it is not there");
        let wanted = ports.wanted.borrow().clone();
        lend_what_is_given(&engine, &wanted, &made_up_ports(), &mut Lent::new()).await;
        let id = made_up_ports()[0].id.clone();
        ports.give(&engine, id.clone(), true).await.unwrap();
        let (config, _) = config::check(&paths).unwrap();
        let both = UsbConfig {
            enabled: true,
            given: vec![id.clone()],
        };
        assert_eq!((&config.usb, &*ports.wanted.borrow()), (&both, &both));

        // Off and on again it is still given. Taken back and off, nothing of it stays.
        ports.want(&engine, false).await.unwrap();
        let (config, _) = config::check(&paths).unwrap();
        assert_eq!(config.usb.given, both.given);
        ports.give(&engine, id, false).await.unwrap();
        let (config, _) = config::check(&paths).unwrap();
        assert_eq!(config.usb, UsbConfig::default());
        assert!(!paths.config_file.exists());
    }

    /// The agent's end, once it was asked for an adapter.
    async fn asked(mut agent: DuplexStream, answer: AgentMessage) -> DuplexStream {
        let mut decoder = FrameDecoder::new();
        let target = loop {
            if let Some(target) = decoder.next_message::<StreamTarget>().unwrap() {
                break target;
            }
            let mut buffer = [0; 512];
            let read = agent.read(&mut buffer).await.unwrap();
            decoder.push(&buffer[..read]);
        };
        let name = "usb-hideCore_Made-up_serial_port_echo-if00".to_owned();
        assert_eq!(target, StreamTarget::UsbSerial { speed: 2, name });
        let early = decoder.into_remaining();
        assert!(early.is_empty(), "nothing before the answer: {early:?}");
        agent.write_all(&encode(&answer).unwrap()).await.unwrap();
        agent
    }

    #[tokio::test]
    async fn a_linux_without_usb_says_so() {
        let (ours, agent) = duplex(4096);
        let message = "no USB".to_owned();
        let who = MadeUp::Echo.identity();
        let link = who.link();
        let (given, _) = tokio::join!(
            across(ours, &who, &link, MadeUp::Echo, async {
                panic!("it is not there")
            }),
            asked(agent, AgentMessage::Error { message })
        );
        assert_eq!(given.unwrap_err().to_string(), "no USB");
    }

    #[tokio::test]
    async fn linux_talks_to_the_adapter_until_it_lets_go() {
        let (ours, agent) = duplex(4096);
        let given = tokio::spawn(async move {
            let who = MadeUp::Echo.identity();
            across(
                ours,
                &who,
                &who.link(),
                MadeUp::Echo,
                std::future::pending(),
            )
            .await
        });
        let agent = asked(agent, AgentMessage::Done).await;
        let (mut linux, kernel) = duplex(4096);
        let relay = tokio::spawn(hidecore_stream::relay(kernel, agent));
        // It wants to know what the device is.
        let words = [1, 7, 0x1_0002, 1, 0, 0, 18, 0, 0, 0];
        let mut question: Vec<u8> = words
            .iter()
            .flat_map(|word: &u32| word.to_be_bytes())
            .collect();
        question.extend([0x80, 6, 0, 1, 0, 0, 18, 0]);
        linux.write_all(&question).await.unwrap();
        let mut answer = [0; 48 + 18];
        linux.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer[..8], [0, 0, 0, 3, 0, 0, 0, 7]);
        assert_eq!(answer[48..50], [18, 1]);
        drop(linux);
        given.await.unwrap().unwrap();
        relay.await.unwrap().unwrap();
    }
}

/// Against the real agent and the real kernel, which `guest/usb-test.sh` boots.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod guest_tests {
    use std::time::{Duration, Instant};

    use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
    use hidecore_platform::ipc::Stream;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::agent::Agent;

    /// Through the socket of vhost-device-vsock, which wants to hear the port first.
    async fn connect(port: u32) -> Stream {
        let socket = std::env::var("HIDECORE_TEST_VSOCK").expect("guest/usb-test.sh says it");
        let mut stream = Stream::connect(socket).await.unwrap();
        let line = format!("CONNECT {port}\n");
        stream.write_all(line.as_bytes()).await.unwrap();
        while stream.read_u8().await.expect("the agent listens") != b'\n' {}
        let (ours, theirs) = Stream::pair().unwrap();
        tokio::spawn(pass_on(theirs, stream));
        ours
    }

    /// vhost-device-vsock 0.4 does not tell the guest of a connection that was closed with bytes
    /// unread. So nothing stays unread here when `one` is closed.
    async fn pass_on(one: Stream, vsock: Stream) {
        let (mut one_reader, mut one_writer) = one.into_split();
        let (mut vsock_reader, mut vsock_writer) = vsock.into_split();
        tokio::join!(
            async {
                let _ = tokio::io::copy(&mut one_reader, &mut vsock_writer).await;
                let _ = vsock_writer.shutdown().await;
            },
            async {
                let _ = tokio::io::copy(&mut vsock_reader, &mut one_writer).await;
                let _ = one_writer.shutdown().await;
                let _ = tokio::io::copy(&mut vsock_reader, &mut tokio::io::sink()).await;
            }
        );
    }

    /// What a command in the guest says.
    async fn sh(command: &str) -> String {
        let mut agent = Agent::greet(connect(AGENT_PORT).await).await.unwrap();
        let argv = ["sh", "-c", command].map(str::to_owned).to_vec();
        match agent.ask(&HostMessage::Run { argv }).await.unwrap() {
            AgentMessage::Output { stdout, stderr, .. } => format!("{stdout}{stderr}"),
            other => panic!("{other:?}"),
        }
    }

    async fn until(command: &str, says: &str) {
        let begin = Instant::now();
        loop {
            let said = sh(command).await;
            if said.trim() == says {
                return;
            }
            assert!(
                begin.elapsed() < Duration::from_secs(30),
                "{command}: {said}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn given(port: MadeUp) -> JoinHandle<io::Result<()>> {
        let guest = connect(STREAM_PORT).await;
        tokio::spawn(async move {
            let who = port.identity();
            across(guest, &who, &who.link(), port, std::future::pending()).await
        })
    }

    /// As when the daemon goes: nobody says goodbye.
    async fn cut(given: JoinHandle<io::Result<()>>) {
        given.abort();
        assert!(given.await.unwrap_err().is_cancelled());
    }

    const NAMES: &str = "ls /dev/serial/by-id | tr '\\n' ' '";
    const PORTS: &str = "ls /dev | grep -c ttyACM";
    const ECHO: &str = "usb-hideCore_Made-up_serial_port_echo-if00";
    const STUCK: &str = "usb-hideCore_Made-up_serial_port_stuck-if00";

    async fn says_hello() {
        let hello = format!(
            "stty -F /dev/serial/by-id/{ECHO} raw -echo 921600 && \
             exec 3<>/dev/serial/by-id/{ECHO} && echo hello >&3 && head -n1 <&3"
        );
        assert_eq!(sh(&hello).await, "hello\n");
    }

    #[tokio::test]
    #[ignore = "guest/usb-test.sh runs it"]
    async fn the_guest_has_a_port_for_as_long_as_the_daemon_gives_it() {
        until(PORTS, "0").await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        // Also the ordinary user of a container can have it.
        until("stat -c '%a %g' /dev/ttyACM0", "666 20").await;
        says_hello().await;

        // The daemon goes: Linux has neither the port nor its name. Then it is given again.
        cut(echo).await;
        until(PORTS, "0").await;
        until(NAMES, "").await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        says_hello().await;

        // A second one beside it, which goes while a program writes to it.
        let stuck = given(MadeUp::Stuck).await;
        until(NAMES, &format!("{ECHO} {STUCK}")).await;
        sh(&format!(
            "cat /dev/zero > /dev/serial/by-id/{STUCK} 2>/dev/null & echo $! > /run/usb-test"
        ))
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let writes = "kill -0 $(cat /run/usb-test) 2>/dev/null && echo yes || echo no";
        assert_eq!(sh(writes).await, "yes\n");
        cut(stuck).await;
        until(NAMES, ECHO).await;
        until(writes, "no").await;
        says_hello().await;

        // Linux lets go of it, and the daemon hears that.
        sh("echo 0 > /sys/devices/platform/vhci_hcd.0/detach").await;
        let ended = tokio::time::timeout(Duration::from_secs(10), echo).await;
        ended.expect("it ends").unwrap().unwrap();
        until(NAMES, "").await;

        // Given and cut off at once, before Linux knows what it is, and more often than there are
        // places for devices.
        for wait in 0..20 {
            let echo = given(MadeUp::Echo).await;
            tokio::time::sleep(Duration::from_millis(wait * 40)).await;
            cut(echo).await;
        }
        until(PORTS, "0").await;
        until(NAMES, "").await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        says_hello().await;
        cut(echo).await;
    }

    /// Linux waits five seconds for an answer. When it gives that up, the next device has the
    /// place of the one that did not answer, and hears of it instead.
    #[tokio::test]
    #[ignore = "guest/usb-test.sh runs it"]
    async fn the_guest_has_a_port_after_a_device_that_never_answered() {
        until(PORTS, "0").await;
        let mute = tokio::spawn(async {
            let target = StreamTarget::UsbSerial {
                speed: SPEED,
                name: "mute".to_owned(),
            };
            let tunnel = ports::ask_for(connect(STREAM_PORT).await, target).await?;
            let (mut ours, theirs) = tokio::io::duplex(BETWEEN);
            let hears = async { tokio::io::copy(&mut ours, &mut tokio::io::sink()).await };
            let tunnel = tunnel.map_err(io::Error::other)?;
            tokio::join!(hidecore_stream::relay(theirs, tunnel), hears)
                .1
                .map(drop)
        });
        tokio::time::sleep(Duration::from_secs(2)).await;
        cut(mute).await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        says_hello().await;
        cut(echo).await;
        until(NAMES, "").await;
    }

    /// The same with a port of this computer's behind it: a terminal, whose other end is the board.
    #[tokio::test]
    #[ignore = "guest/usb-test.sh runs it"]
    async fn the_guest_talks_to_a_port_of_this_computer() {
        use std::io::{Read, Write};

        use serialport::{SerialPort, TTYPort};

        let (mut board, end) = TTYPort::pair().unwrap();
        board.set_timeout(Duration::from_secs(20)).unwrap();
        let file = PathBuf::from(end.name().unwrap());
        // A terminal ends once nobody has it open, and a port does not.
        let (both, not_ours) = (rustix::fs::OFlags::RDWR, rustix::fs::OFlags::NOCTTY);
        let _kept = rustix::fs::open(&file, both | not_ours, rustix::fs::Mode::empty()).unwrap();
        drop(end);
        let who = Identity {
            vendor: 0x1a86,
            product: 0x7523,
            maker: String::new(),
            name: "USB Serial".to_owned(),
            serial: String::new(),
            interface: 0,
        };
        let link = who.link();
        let give = |file: PathBuf| {
            let (who, link) = (who.clone(), link.clone());
            tokio::spawn(async move {
                let guest = connect(STREAM_PORT).await;
                let port = serial::Serial::new(file);
                across(guest, &who, &link, port, std::future::pending()).await
            })
        };
        let port = give(file.clone());
        until(NAMES, &link).await;
        // Nobody there has it open, so this computer's programs can have it.
        drop(TTYPort::open(&serialport::new(file.to_string_lossy(), 9600)).unwrap());
        let board = tokio::task::spawn_blocking(move || {
            let mut said = [0; 5];
            board.read_exact(&mut said).unwrap();
            assert_eq!(&said, b"ping\n");
            assert_eq!(board.baud_rate().unwrap(), 460_800);
            board.write_all(b"pong\n").unwrap();
            board
        });
        let ask = format!(
            "stty -F /dev/serial/by-id/{link} raw -echo 460800 && \
             exec 3<>/dev/serial/by-id/{link} && echo ping >&3 && head -n1 <&3"
        );
        assert_eq!(sh(&ask).await, "pong\n");
        let board = board.await.unwrap();

        // Another program has it when Linux wants it: Linux loses it, and it says why.
        let other = TTYPort::open(&serialport::new(file.to_string_lossy(), 9600));
        let other = other.expect("Linux closed it");
        sh(&format!("cat /dev/serial/by-id/{link} & sleep 1; kill $!")).await;
        let lost = tokio::time::timeout(Duration::from_secs(10), port).await;
        let lost = lost.expect("it ends").unwrap().unwrap_err();
        assert_eq!(lost.kind(), io::ErrorKind::ResourceBusy, "{lost}");
        until(NAMES, "").await;
        drop(other);

        // Pulled out while a program has it open.
        let port = give(file);
        until(NAMES, &link).await;
        sh(&format!("cat /dev/serial/by-id/{link} > /dev/null 2>&1 &")).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(board);
        let gone = tokio::time::timeout(Duration::from_secs(10), port).await;
        assert!(gone.expect("it ends").unwrap().is_err());
        until(NAMES, "").await;
    }
}
