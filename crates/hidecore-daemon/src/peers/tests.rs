//! Two computers in one process, over 127.0.0.1 alone, each with an engine that is only
//! threads.

use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hidecore_core::builder::Network;
use hidecore_core::peers::{Page, PageRequest, PeerReply, PeerRequest};
use hidecore_core::protocol::PROTOCOL_VERSION;
use hidecore_peers::key::{InMemory, Key};
use hidecore_peers::pairs::{Forgetful, Guest as Paired, Rights};
use hidecore_peers::tls::{For, call, sender};
use hidecore_platform::ipc::{self, Stream};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;

use super::*;
use crate::engine::tests::FakeBackend;

const SOON: Duration = Duration::from_secs(10);

type Fake = Arc<FakeBackend>;

struct Computer {
    peers: Arc<Peers<Fake>>,
    engine: Arc<Engine<Fake>>,
    backend: Fake,
    keeper: Arc<Forgetful>,
    /// How often the key was asked for.
    looked: Arc<AtomicUsize>,
    little: Arc<AtomicBool>,
    paths: Paths,
    _home: tempfile::TempDir,
}

fn times() -> Times {
    Times {
        idle: Duration::from_secs(60),
        last_words: Duration::from_millis(500),
        retry: Duration::from_millis(50),
        networks: Duration::from_millis(100),
        room: Duration::from_millis(50),
        sizes: Duration::from_millis(100),
        seen: Duration::from_millis(100),
    }
}

fn config(port: u16) -> BuildsConfig {
    BuildsConfig {
        address: Some(Ipv4Addr::LOCALHOST.into()),
        port,
        ..BuildsConfig::default()
    }
}

fn computer(name: &str, builds: BuildsConfig, times: Times) -> Computer {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::for_home(home.path());
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let backend = Fake::default();
    let engine = Engine::new(backend.clone());
    let keeper = Arc::new(Forgetful::default());
    let looked = Arc::new(AtomicUsize::new(0));
    let little = Arc::new(AtomicBool::new(false));
    let system = System {
        keeper: Box::new({
            let (keeper, looked, name) = (keeper.clone(), looked.clone(), name.to_owned());
            move || {
                looked.fetch_add(1, Ordering::SeqCst);
                Ok((keeper.clone(), name.clone()))
            }
        }),
        interfaces: Box::new(|| {
            Ok(vec![net::Interface {
                address: Ipv4Addr::LOCALHOST.into(),
                bits: 8,
            }])
        }),
        room: Box::new({
            let little = little.clone();
            move || {
                Some(Space {
                    free: if little.load(Ordering::SeqCst) {
                        1 << 20
                    } else {
                        1 << 40
                    },
                    total: 1 << 41,
                })
            }
        }),
        name: name.into(),
        times,
    };
    let size = EngineSize {
        processors: 8,
        memory: 16 << 30,
    };
    let peers = Peers::new(engine.clone(), paths.clone(), builds, size, system);
    Computer {
        peers,
        engine,
        backend,
        keeper,
        looked,
        little,
        paths,
        _home: home,
    }
}

/// The app or the command line.
struct Client {
    stream: Stream,
    decoder: FrameDecoder,
}

impl Client {
    async fn to(computer: &Computer) -> Self {
        let (stream, theirs) = ipc::pair().unwrap();
        let peers = computer.peers.clone();
        tokio::spawn(async move {
            let client = socket::Client::new(theirs);
            let _ = socket::session(client, &peers).await;
        });
        let mut client = Self {
            stream,
            decoder: FrameDecoder::new(),
        };
        client
            .send(&PeerRequest::Hello {
                version: PROTOCOL_VERSION,
                client: "test".into(),
            })
            .await;
        assert!(matches!(client.next().await, PeerReply::Hello { .. }));
        client
    }

    async fn send(&mut self, message: &impl Serialize) {
        self.stream
            .write_all(&encode(message).unwrap())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> PeerReply {
        let read = async {
            let mut buffer = [0; 4096];
            loop {
                if let Some(reply) = self.decoder.next_message().unwrap() {
                    return reply;
                }
                let read = self.stream.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0, "closed");
                self.decoder.push(&buffer[..read]);
            }
        };
        timeout(SOON, read).await.expect("an answer")
    }

    async fn ask(&mut self, request: PeerRequest) -> PeerReply {
        self.send(&request).await;
        self.next().await
    }

    async fn done(&mut self, request: PeerRequest) {
        assert_eq!(self.ask(request).await, PeerReply::Done);
    }

    async fn page(&mut self) -> Page {
        match self.next().await {
            PeerReply::Page { page } => page,
            other => panic!("{other:?}"),
        }
    }
}

/// Turns one on as a client does.
async fn on(computer: &Computer, side: Side) {
    let mut client = Client::to(computer).await;
    client.send(&PeerRequest::TurnOn { side }).await;
    loop {
        match client.next().await {
            PeerReply::Progress { .. } => {}
            reply => return assert_eq!(reply, PeerReply::Done),
        }
    }
}

fn address(computer: &Computer) -> String {
    let now = computer.peers.now().borrow().clone();
    now.for_others.addresses.first().expect("listens").clone()
}

/// A sender that the desktop knows, without the page.
struct Sender {
    key: Arc<dyn Key>,
    id: Id,
    builder: PublicKey,
    at: String,
}

async fn known(desktop: &Computer) -> Sender {
    let (pairs, _) = desktop.peers.pairs().await.unwrap();
    let key: Arc<dyn Key> = Arc::new(InMemory::new().unwrap().0);
    let guest = Paired {
        key: key.public(),
        name: "laptop".into(),
        rights: Rights::default(),
    };
    let own = pairs.key().public();
    pairs.let_in(own, guest).unwrap();
    desktop.peers.reread(&pairs).await;
    Sender {
        id: id(&key.public()),
        key,
        builder: own,
        at: address(desktop),
    }
}

impl Sender {
    async fn connect(&self) -> io::Result<TlsStream<TcpStream>> {
        let stream = TcpStream::connect(&self.at).await?;
        let config = sender(self.key.clone(), Arc::new(self.builder), For::Work);
        call(config, stream).await
    }

    /// A connection that carries bytes to a builder and back.
    async fn building(&self) -> TlsStream<TcpStream> {
        let mut stream = self.connect().await.unwrap();
        say(&mut stream, "hello").await;
        assert_eq!(hear(&mut stream, 5).await, "hello");
        stream
    }
}

async fn say(stream: &mut TlsStream<TcpStream>, text: &str) {
    stream.write_all(text.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
}

async fn hear(stream: &mut TlsStream<TcpStream>, length: usize) -> String {
    let mut heard = vec![0; length];
    timeout(SOON, stream.read_exact(&mut heard))
        .await
        .expect("bytes")
        .unwrap();
    String::from_utf8(heard).unwrap()
}

/// All that still comes until the connection is over, however it ends.
async fn rest(stream: &mut TlsStream<TcpStream>) -> String {
    let mut all = Vec::new();
    let _ = timeout(SOON, stream.read_to_end(&mut all))
        .await
        .expect("an end");
    String::from_utf8(all).unwrap()
}

async fn until(what: impl Fn() -> bool) {
    let wait = async {
        while !what() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(SOON, wait).await.expect("it happens");
}

fn asked(computer: &Computer) -> Vec<HostMessage> {
    computer.backend.peers.asked.lock().unwrap().clone()
}

fn text(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_default()
}

fn guests(computer: &Computer) -> Vec<Guest> {
    computer.peers.now().borrow().for_others.computers.clone()
}

fn is_on(computer: &Computer, side: Side) -> bool {
    let builds = config::check(&computer.paths).unwrap().0.builds;
    match side {
        Side::ForOthers => builds.for_others,
        Side::OnOthers => builds.on_others,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn off_means_no_port_and_no_key() {
    let desktop = computer("desk", config(0), times());
    desktop.peers.start();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(desktop.looked.load(Ordering::SeqCst), 0);
    assert!(desktop.peers.door.lock().await.is_none());
    assert!(!desktop.paths.peers_dir().exists());
    let mut client = Client::to(&desktop).await;
    let PeerReply::Now { now } = client.ask(PeerRequest::Look).await else {
        panic!("no state")
    };
    assert_eq!(now, Now::default());
    assert_eq!(desktop.backend.boots.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn on_listens_and_off_closes_the_port() {
    let desktop = computer("desk", config(0), times());
    let mut client = Client::to(&desktop).await;
    client
        .send(&PeerRequest::TurnOn {
            side: Side::ForOthers,
        })
        .await;
    let step = client.next().await;
    let text = "Downloading BuildKit".to_owned();
    let progress = Progress::Step { text };
    assert_eq!(step, PeerReply::Progress { progress });
    assert_eq!(client.next().await, PeerReply::Done);
    assert!(is_on(&desktop, Side::ForOthers));
    let at = address(&desktop);
    drop(TcpStream::connect(&at).await.expect("listens"));

    let off = PeerRequest::TurnOff {
        side: Side::ForOthers,
    };
    client.done(off).await;
    assert!(!is_on(&desktop, Side::ForOthers));
    assert!(TcpStream::connect(&at).await.is_err());
    let now = desktop.peers.now().borrow().clone();
    assert!(!now.for_others.on && now.for_others.addresses.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_does_not_download_stays_off() {
    let desktop = computer("desk", config(0), times());
    *desktop.backend.peers.no_buildkit.lock().unwrap() = Some("no network".into());
    let mut client = Client::to(&desktop).await;
    let turn_on = PeerRequest::TurnOn {
        side: Side::ForOthers,
    };
    assert!(matches!(
        client.ask(turn_on).await,
        PeerReply::Progress { .. }
    ));
    let message = "no network".to_owned();
    assert_eq!(client.next().await, PeerReply::Error { message });
    assert!(!is_on(&desktop, Side::ForOthers));
    assert!(desktop.peers.door.lock().await.is_none());
    assert!(!desktop.peers.now().borrow().for_others.on);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_that_is_taken_is_told_and_tried_again() {
    let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let builds = BuildsConfig {
        for_others: true,
        ..config(port)
    };
    let desktop = computer("desk", builds, times());
    desktop.peers.start();
    let trouble = || desktop.peers.now().borrow().for_others.trouble.clone();
    until(|| trouble().is_some()).await;
    assert!(trouble().unwrap().contains(&format!("port {port}")));
    drop(taken);
    until(|| trouble().is_none() && !desktop.peers.now().borrow().for_others.addresses.is_empty())
        .await;
    // Listening does not start the engine.
    assert_eq!(desktop.backend.boots.load(Ordering::SeqCst), 0);
    desktop.peers.end().await;
}

/// Both pages, up to the digits, which are the same.
async fn to_the_digits(desktop: &Computer, laptop: &Computer) -> (Client, Client) {
    on(desktop, Side::ForOthers).await;
    on(laptop, Side::OnOthers).await;
    let mut called = Client::to(desktop).await;
    called
        .send(&PeerRequest::Pair {
            side: Side::ForOthers,
        })
        .await;
    let Page::Waiting { addresses, .. } = called.page().await else {
        panic!("not waiting")
    };
    let mut calling = Client::to(laptop).await;
    calling
        .send(&PeerRequest::Pair {
            side: Side::OnOthers,
        })
        .await;
    assert!(matches!(calling.page().await, Page::Waiting { .. }));
    let address = addresses[0].clone();
    calling.send(&PageRequest::Call { address }).await;
    assert!(matches!(calling.page().await, Page::Calling { .. }));
    let Page::Digits { digits } = calling.page().await else {
        panic!("no digits")
    };
    assert_eq!(digits.len(), 6);
    assert_eq!(called.page().await, Page::Digits { digits });
    (called, calling)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_pair_when_both_say_yes() {
    let desktop = computer("desk", config(0), times());
    let laptop = computer("laptop", config(0), times());
    let (mut called, mut calling) = to_the_digits(&desktop, &laptop).await;
    calling.send(&PageRequest::Answer { same: true }).await;
    assert!(matches!(
        calling.page().await,
        Page::WaitingForTheOther { .. }
    ));
    called.send(&PageRequest::Answer { same: true }).await;
    assert!(matches!(
        called.page().await,
        Page::WaitingForTheOther { .. }
    ));
    let Page::Paired { name, id: guest } = called.page().await else {
        panic!("not paired")
    };
    assert_eq!(name, "laptop");
    let Page::Paired {
        name, id: builder, ..
    } = calling.page().await
    else {
        panic!("not paired")
    };
    assert_eq!(name, "desk");
    assert_eq!(guests(&desktop)[0].id, guest);
    let now = laptop.peers.now().borrow().clone();
    let one = &now.on_others.computers[0];
    assert_eq!((&one.id, one.context.as_str()), (&builder, "desk"));
    assert_eq!(one.at[0], address(&desktop));
    assert_ne!(guest, builder);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_pairs_nobody() {
    let desktop = computer("desk", config(0), times());
    let laptop = computer("laptop", config(0), times());
    let (mut called, mut calling) = to_the_digits(&desktop, &laptop).await;
    calling.send(&PageRequest::Answer { same: false }).await;
    for client in [&mut calling, &mut called] {
        let Page::Waiting { failed, .. } = client.page().await else {
            panic!("not waiting again")
        };
        assert!(failed.is_some());
    }
    assert!(guests(&desktop).is_empty());
    assert!(laptop.peers.now().borrow().on_others.computers.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_ends_with_its_client_and_there_is_one_at_a_time() {
    let desktop = computer("desk", config(0), times());
    let pair = PeerRequest::Pair {
        side: Side::ForOthers,
    };
    let mut client = Client::to(&desktop).await;
    let PeerReply::Error { message } = client.ask(pair.clone()).await else {
        panic!("off")
    };
    assert_eq!(message, "Turn on \"Build for other computers\" first.");
    on(&desktop, Side::ForOthers).await;
    let mut first = Client::to(&desktop).await;
    first.send(&pair).await;
    assert!(matches!(first.page().await, Page::Waiting { .. }));
    let page = desktop
        .peers
        .door
        .lock()
        .await
        .as_ref()
        .unwrap()
        .page
        .clone();
    assert!(page.is_open());
    let mut second = Client::to(&desktop).await;
    let PeerReply::Error { message } = second.ask(pair.clone()).await else {
        panic!("a second page")
    };
    assert_eq!(message, "A pairing page is open already.");
    assert!(page.is_open());
    drop(first);
    until(|| !page.is_open() && !desktop.peers.page_open.load(Ordering::SeqCst)).await;
    let mut third = Client::to(&desktop).await;
    third.send(&pair).await;
    assert!(matches!(third.page().await, Page::Waiting { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_goes_there_and_back() {
    let desktop = computer("desk", config(0), times());
    desktop.peers.start();
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut stream = laptop.building().await;
    let guest = guests(&desktop).remove(0);
    assert!(guest.builds && guest.last_here.is_some());
    assert_eq!(guest.from, Some(Ipv4Addr::LOCALHOST.into()));
    let built = desktop.backend.peers.built.lock().unwrap().clone();
    let [
        StreamTarget::Builder {
            whose,
            limits,
            reach,
        },
    ] = &built[..]
    else {
        panic!("{built:?}")
    };
    assert_eq!(whose, &laptop.id);
    let expected = Limits {
        processors: 4,
        memory: 8 << 30,
        disk: 20 << 30,
    };
    assert_eq!(limits, &expected);
    assert!(!reach.private_networks);
    assert!(reach.refused.contains(&Network::new([127, 0, 0, 1], 32)));

    stream.shutdown().await.unwrap();
    assert_eq!(rest(&mut stream).await, "after you");
    until(|| !guests(&desktop)[0].builds).await;
    let seen = desktop.paths.peers_dir().join("seen.json");
    until(|| text(&seen).contains(&laptop.id.to_string())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_word_is_read_after_the_builder_ended() {
    let desktop = computer("desk", config(0), times());
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut stream = laptop.building().await;
    say(&mut stream, "end").await;
    assert_eq!(rest(&mut stream).await, "the last word");
    // And the connection does not stay for one that says nothing more.
    until(|| !guests(&desktop)[0].builds).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_connection_ends() {
    let short = Times {
        idle: Duration::from_millis(300),
        ..times()
    };
    let desktop = computer("desk", config(0), short);
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut stream = laptop.building().await;
    assert_eq!(rest(&mut stream).await, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_refuses_first_and_then_the_builder_goes() {
    let desktop = computer("desk", config(0), times());
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut stream = laptop.building().await;
    let mut client = Client::to(&desktop).await;
    let id = laptop.id.clone();
    client.done(PeerRequest::Remove { id }).await;
    assert_eq!(rest(&mut stream).await, "");
    let whose = laptop.id.clone();
    assert_eq!(
        asked(&desktop),
        [
            HostMessage::StopBuilder {
                whose: whose.clone()
            },
            HostMessage::DeleteBuilder { whose }
        ]
    );
    assert!(guests(&desktop).is_empty());
    // Refused at the door: the handshake, or what comes after it, ends.
    let refused = async {
        let mut stream = laptop.connect().await?;
        say(&mut stream, "hello").await;
        stream.read_exact(&mut [0; 5]).await
    };
    assert!(timeout(SOON, refused).await.unwrap().is_err());
    let again = PeerRequest::Remove { id: laptop.id };
    assert!(matches!(client.ask(again).await, PeerReply::Error { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_off_ends_what_runs() {
    let desktop = computer("desk", config(0), times());
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut stream = laptop.building().await;
    let mut client = Client::to(&desktop).await;
    let off = PeerRequest::TurnOff {
        side: Side::ForOthers,
    };
    client.done(off).await;
    assert_eq!(rest(&mut stream).await, "");
    let whose = laptop.id.clone();
    assert_eq!(asked(&desktop), [HostMessage::StopBuilder { whose }]);
    assert!(laptop.connect().await.is_err());
    // The pair is kept.
    assert_eq!(guests(&desktop).len(), 1);
}

/// What the caller of a build reads, as a client of gRPC's does.
async fn told(laptop: &Sender) -> String {
    let stream = laptop.connect().await.unwrap();
    let path = "/moby.buildkit.v1.Control/Info";
    let called = hidecore_grpc::call::<()>(stream, path, &[], &(), |()| false);
    let error = timeout(SOON, called).await.unwrap();
    error.unwrap_err().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_engine_says_reaches_the_caller() {
    let desktop = computer("desk", config(0), times());
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    *desktop.backend.peers.fails.lock().unwrap() = Some("16 computers build here".into());
    assert_eq!(told(&laptop).await, "16 computers build here");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_stops_the_builders_and_refuses() {
    let desktop = computer("desk", config(0), times());
    desktop.peers.start();
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let _stream = laptop.building().await;
    desktop.little.store(true, Ordering::SeqCst);
    let whose = laptop.id.clone();
    until(|| {
        asked(&desktop).contains(&HostMessage::StopBuilder {
            whose: whose.clone(),
        })
    })
    .await;
    assert!(told(&laptop).await.contains("almost full"));
    desktop.little.store(false, Ordering::SeqCst);
    laptop.building().await;
    desktop.peers.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_builder_is_deleted_when_the_engine_runs_again() {
    let desktop = computer("desk", config(0), times());
    desktop.peers.start();
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    desktop.engine.stop().await.unwrap();
    let boots = desktop.backend.boots.load(Ordering::SeqCst);
    let mut client = Client::to(&desktop).await;
    let id = laptop.id.clone();
    client.done(PeerRequest::Remove { id }).await;
    let left = desktop.paths.peers_dir().join("leftover.json");
    assert!(text(&left).contains(&laptop.id.to_string()));
    assert!(asked(&desktop).is_empty());
    assert_eq!(desktop.backend.boots.load(Ordering::SeqCst), boots);

    desktop.engine.machine().await.unwrap();
    until(|| !left.exists()).await;
    let whose = laptop.id;
    assert_eq!(asked(&desktop), [HostMessage::DeleteBuilder { whose }]);
    desktop.peers.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn emptying_keeps_the_pair() {
    let desktop = computer("desk", config(0), times());
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut client = Client::to(&desktop).await;
    client.done(PeerRequest::Empty { id: None }).await;
    let whose = laptop.id.clone();
    assert_eq!(asked(&desktop), [HostMessage::DeleteBuilder { whose }]);
    assert_eq!(guests(&desktop).len(), 1);
    laptop.building().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rights_and_a_new_key() {
    let desktop = computer("desk", config(0), times());
    on(&desktop, Side::ForOthers).await;
    let laptop = known(&desktop).await;
    let mut client = Client::to(&desktop).await;
    let id = laptop.id.clone();
    let reach = PeerRequest::PrivateNetworks { id, reach: true };
    client.done(reach).await;
    assert!(guests(&desktop)[0].private_networks);
    laptop.building().await;
    let built = desktop.backend.peers.built.lock().unwrap().clone();
    let Some(StreamTarget::Builder { reach, .. }) = built.last() else {
        panic!("{built:?}")
    };
    assert!(reach.private_networks);

    let before = desktop.keeper.find().unwrap().unwrap().key.public();
    client.done(PeerRequest::NewKey).await;
    assert_ne!(desktop.keeper.find().unwrap().unwrap().key.public(), before);
    assert!(guests(&desktop).is_empty());
    // It listens again, with the new key.
    drop(TcpStream::connect(address(&desktop)).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_hears_each_change() {
    let desktop = computer("desk", config(0), times());
    let mut watcher = Client::to(&desktop).await;
    let PeerReply::Now { now } = watcher.ask(PeerRequest::Watch).await else {
        panic!("no state")
    };
    assert!(!now.for_others.on);
    on(&desktop, Side::ForOthers).await;
    loop {
        let PeerReply::Now { now } = watcher.next().await else {
            panic!("no state")
        };
        if now.for_others.on && !now.for_others.addresses.is_empty() {
            break;
        }
    }
}

/// What listens for the app and the command line, at a path of the test's own.
fn served(computer: &Computer) -> std::path::PathBuf {
    let socket = if cfg!(windows) {
        let name = computer.paths.data_dir.to_string_lossy();
        let name: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
        format!(r"\\.\pipe\hidecore-test-{name}").into()
    } else {
        computer.paths.data_dir.join("peers.sock")
    };
    let listener = ipc::Listener::bind(&socket).unwrap();
    tokio::spawn(socket::serve(listener, computer.peers.clone()));
    socket
}

#[tokio::test(flavor = "multi_thread")]
async fn the_clients_library_pairs_two_and_turns_off() {
    use hidecore_client::peers::Client;

    let desktop = computer("desk", config(0), times());
    let laptop = computer("laptop", config(0), times());
    let (there, here) = (served(&desktop), served(&laptop));
    let pairing = tokio::task::spawn_blocking(move || {
        let connect = |socket| Client::connect_to(socket).unwrap().expect("runs");
        let mut steps = 0;
        connect(&there)
            .turn_on(Side::ForOthers, |_| steps += 1)
            .unwrap();
        assert_eq!(steps, 1);
        connect(&here).turn_on(Side::OnOthers, |_| {}).unwrap();

        let mut called = connect(&there);
        called.pair(Side::ForOthers).unwrap();
        let Page::Waiting { addresses, .. } = called.next_page().unwrap() else {
            panic!("not waiting")
        };
        let mut calling = connect(&here);
        calling.pair(Side::OnOthers).unwrap();
        calling.next_page().unwrap();
        calling.call(addresses[0].clone()).unwrap();
        assert!(matches!(calling.next_page().unwrap(), Page::Calling { .. }));
        assert!(matches!(calling.next_page().unwrap(), Page::Digits { .. }));
        assert!(matches!(called.next_page().unwrap(), Page::Digits { .. }));
        calling.answer(true).unwrap();
        called.answer(true).unwrap();
        for client in [&mut calling, &mut called] {
            while !matches!(client.next_page().unwrap(), Page::Paired { .. }) {}
        }

        let mut client = connect(&there);
        let now = client.look().unwrap();
        let id = now.for_others.computers[0].id.clone();
        client.private_networks(id.clone(), true).unwrap();
        client.empty(None).unwrap();
        client.remove(id.clone()).unwrap();
        assert!(client.remove(id).is_err());
        client.turn_off(Side::ForOthers).unwrap();
        assert!(!client.look().unwrap().for_others.on);
        let mut watcher = connect(&there);
        watcher.watch().unwrap();
        assert!(!watcher.next_now().unwrap().for_others.on);
    });
    timeout(SOON, pairing).await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_there_yet_says_so() {
    let desktop = computer("desk", config(0), times());
    let mut client = Client::to(&desktop).await;
    let message = on_others::NOT_YET.to_owned();
    let answer = client.ask(PeerRequest::BuildsGo { to: None }).await;
    assert_eq!(answer, PeerReply::Error { message });
}
