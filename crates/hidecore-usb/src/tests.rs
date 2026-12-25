use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::*;
use crate::made_up::MadeUp;

const NOTES: u32 = 3;
const BYTES: u32 = 1;

/// Longer than anything here takes, also on a busy computer.
const PATIENCE: Duration = Duration::from_secs(20);

/// Linux, as far as the tests need one.
struct Linux {
    stream: DuplexStream,
    number: u32,
}

/// An answer: its kind and number, the status, how many bytes it is about, and those it brings.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    kind: u32,
    number: u32,
    status: i32,
    len: usize,
}

type Served = JoinHandle<io::Result<()>>;

/// Whether to say and how much, or whether to hear and how much at most.
enum Way<'a> {
    Out(&'a [u8]),
    In(usize),
}

fn submit(number: u32, endpoint: u32, way: Way, setup: [u8; 8]) -> Vec<u8> {
    let (direction, len, data) = match way {
        Way::Out(data) => (0, data.len(), data),
        Way::In(len) => (1, len, &[][..]),
    };
    let words = [
        1, number, 0x1_0002, direction, endpoint, 0, len as u32, 0, 0, 0,
    ];
    let mut command: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
    command.extend(setup);
    command.extend(data);
    command
}

fn unlink(number: u32, of: u32) -> Vec<u8> {
    let words = [2, number, 0x1_0002, 0, 0, of, 0, 0, 0, 0, 0, 0];
    words
        .iter()
        .flat_map(|word: &u32| word.to_be_bytes())
        .collect()
}

impl Linux {
    fn with(port: impl Port, who: Identity) -> (Self, Served) {
        // What the queue of a stream may hold is not what the adapter does.
        let (stream, theirs) = duplex(512);
        let served = tokio::spawn(async move { serve(theirs, &who, port).await });
        (Self { stream, number: 0 }, served)
    }

    fn of(port: MadeUp) -> (Self, Served) {
        Self::with(port, port.identity())
    }

    async fn say(&mut self, bytes: &[u8]) {
        let said = timeout(PATIENCE, self.stream.write_all(bytes)).await;
        said.expect("the adapter reads").expect("it is there");
    }

    async fn submit(&mut self, endpoint: u32, way: Way<'_>, setup: [u8; 8]) -> u32 {
        self.number += 1;
        self.say(&submit(self.number, endpoint, way, setup)).await;
        self.number
    }

    async fn take_back(&mut self, of: u32) {
        self.number += 1;
        self.say(&unlink(self.number, of)).await;
    }

    async fn hear(&mut self) -> Answer {
        let mut header = [0; 48];
        let read = timeout(PATIENCE, self.stream.read_exact(&mut header)).await;
        read.expect("an answer").expect("it is there");
        let word = |at: usize| u32::from_be_bytes(*header[at..].first_chunk().unwrap());
        Answer {
            kind: word(0),
            number: word(4),
            status: word(20) as i32,
            len: word(24) as usize,
        }
    }

    /// Nothing comes for a while.
    async fn silence(&mut self) {
        let heard = timeout(Duration::from_millis(100), self.stream.read_u8()).await;
        assert!(heard.is_err(), "{heard:?}");
    }

    async fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        let read = timeout(PATIENCE, self.stream.read_exact(&mut bytes)).await;
        read.expect("bytes").expect("it is there");
        bytes
    }

    /// Asks the device for something, on endpoint 0.
    async fn ask(&mut self, setup: [u8; 8]) -> Result<Vec<u8>, i32> {
        let len = u16::from_le_bytes([setup[6], setup[7]]);
        let number = self.submit(0, Way::In(len.into()), setup).await;
        let answer = self.hear().await;
        assert_eq!((answer.kind, answer.number), (3, number));
        match answer.status {
            0 => Ok(self.bytes(answer.len).await),
            status => Err(status),
        }
    }

    /// Tells the device something there.
    async fn tell(&mut self, setup: [u8; 8], data: &[u8]) -> i32 {
        let number = self.submit(0, Way::Out(data), setup).await;
        let answer = self.hear().await;
        assert_eq!((answer.kind, answer.number), (3, number));
        if answer.status == 0 {
            assert_eq!(answer.len, data.len());
        }
        answer.status
    }

    /// As the driver does when a program opens the port. Returns the numbers of what waits then.
    async fn open(&mut self) -> Vec<u32> {
        let mut waits = vec![self.submit(NOTES, Way::In(10), [0; 8]).await];
        for _ in 0..16 {
            waits.push(self.submit(BYTES, Way::In(128), [0; 8]).await);
        }
        waits
    }

    async fn taken_back(&mut self, of: u32) -> bool {
        self.take_back(of).await;
        let answer = self.hear().await;
        assert_eq!(
            (answer.kind, answer.number, answer.len),
            (4, self.number, 0)
        );
        match answer.status {
            0 => false,
            -104 => true,
            other => panic!("{other}"),
        }
    }
}

/// What a port was told to do.
type Told = Arc<Mutex<Vec<String>>>;

struct Tells {
    told: Told,
    port: MadeUp,
}

fn short(settings: &Settings) -> String {
    let Settings {
        speed,
        bits,
        parity,
        stop,
        dtr,
        rts,
    } = settings;
    format!(
        "{speed} {bits} {parity:?} {stop:?} {} {}",
        u8::from(*dtr),
        u8::from(*rts)
    )
}

impl Port for Tells {
    type Line = made_up::Line;

    fn open(&mut self, settings: &Settings) -> io::Result<Self::Line> {
        self.told
            .lock()
            .unwrap()
            .push(format!("open {}", short(settings)));
        self.port.open(settings)
    }

    fn set(&mut self, settings: &Settings) -> io::Result<()> {
        if settings.speed == 1 {
            return Err(io::Error::other("no such speed"));
        }
        self.told.lock().unwrap().push(short(settings));
        Ok(())
    }

    fn hold(&mut self, down: bool) -> io::Result<()> {
        self.told.lock().unwrap().push(format!("hold {down}"));
        Ok(())
    }
}

fn coding(speed: u32, rest: [u8; 3]) -> Vec<u8> {
    [&speed.to_le_bytes()[..], &rest].concat()
}

const SET_CODING: [u8; 8] = [0x21, 0x20, 0, 0, 0, 0, 7, 0];

const fn lines(which: u8) -> [u8; 8] {
    [0x21, 0x22, which, 0, 0, 0, 0, 0]
}

#[tokio::test]
async fn it_says_what_it_is() {
    let (mut linux, _) = Linux::of(MadeUp::Echo);
    let device = linux.ask([0x80, 6, 0, 1, 0, 0, 18, 0]).await.unwrap();
    assert_eq!(device.len(), 18);
    assert_eq!(device[8..12], [0x09, 0x12, 0x01, 0x00]);
    // First only the head, to learn how long it is.
    let head = linux.ask([0x80, 6, 0, 2, 0, 0, 9, 0]).await.unwrap();
    let len = u16::from_le_bytes([head[2], head[3]]);
    let all = linux.ask([0x80, 6, 0, 2, 0, 0, 0xff, 0]).await.unwrap();
    assert_eq!((head.len(), all.len()), (9, len.into()));
    assert_eq!(all[..9], head);
    // Each part says how long it is, and they come out even.
    let mut rest = &all[..];
    let mut endpoints = Vec::new();
    while let [len, kind, ..] = *rest {
        if kind == 5 {
            endpoints.push(rest[2]);
        }
        rest = &rest[len.into()..];
    }
    assert_eq!(endpoints, [0x83, 0x81, 0x01]);
    let name = linux.ask([0x80, 6, 2, 3, 9, 4, 0xff, 0]).await.unwrap();
    let name: Vec<_> = name[2..]
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert_eq!(String::from_utf16(&name).unwrap(), "Made-up serial port");
    // It has nothing for a faster cable, and no fourth text.
    assert_eq!(linux.ask([0x80, 6, 0, 6, 0, 0, 10, 0]).await, Err(-32));
    assert_eq!(linux.ask([0x80, 6, 4, 3, 9, 4, 0xff, 0]).await, Err(-32));
    assert_eq!(linux.tell([0, 9, 1, 0, 0, 0, 0, 0], &[]).await, 0);
}

#[tokio::test]
async fn a_long_or_odd_name_stays_a_text() {
    let mut who = MadeUp::Echo.identity();
    who.maker = "é\u{1f980}\n".repeat(100);
    who.serial = String::new();
    let (mut linux, _) = Linux::with(MadeUp::Echo, who);
    let maker = linux.ask([0x80, 6, 1, 3, 9, 4, 0xff, 0]).await.unwrap();
    assert_eq!((maker.len(), maker[0]), (254, 254));
    let maker: Vec<_> = maker[2..]
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let maker = String::from_utf16(&maker).expect("no half of a pair");
    assert!(!maker.contains('\n'));
    let serial = linux.ask([0x80, 6, 3, 3, 9, 4, 0xff, 0]).await.unwrap();
    assert_eq!(serial, [2, 3]);
}

#[tokio::test]
async fn bytes_go_there_and_come_back() {
    let (mut linux, _) = Linux::of(MadeUp::Echo);
    let mut reads: VecDeque<_> = linux.open().await.split_off(1).into();
    let said: Vec<u8> = (0..3 * 1280u32).map(|at| (at / 3) as u8).collect();
    let mut writes = Vec::new();
    for part in said.chunks(1280) {
        writes.push(linux.submit(BYTES, Way::Out(part), [0; 8]).await);
    }
    let mut heard = Vec::new();
    while heard.len() < said.len() || !writes.is_empty() {
        let answer = linux.hear().await;
        assert_eq!((answer.kind, answer.status), (3, 0));
        if writes.first() == Some(&answer.number) {
            writes.remove(0);
            assert_eq!(answer.len, 1280);
        } else {
            // Those that wait for bytes get them in their order.
            assert_eq!(reads.pop_front(), Some(answer.number));
            heard.extend(linux.bytes(answer.len).await);
            reads.push_back(linux.submit(BYTES, Way::In(128), [0; 8]).await);
        }
    }
    assert_eq!(heard, said);
}

#[tokio::test]
async fn the_port_is_open_while_a_program_has_it_open() {
    let told = Told::default();
    let port = Tells {
        told: told.clone(),
        port: MadeUp::Echo,
    };
    let (mut linux, _) = Linux::with(port, MadeUp::Echo.identity());
    // The driver sets it when it finds the device, and nobody has opened it then.
    assert_eq!(linux.tell(SET_CODING, &coding(115_200, [0, 0, 8])).await, 0);
    assert!(told.lock().unwrap().is_empty());
    let waits = linux.open().await;
    assert_eq!(linux.tell(lines(3), &[]).await, 0);
    assert_eq!(linux.tell(SET_CODING, &coding(921_600, [2, 2, 7])).await, 0);
    // The same again is nothing to do.
    assert_eq!(linux.tell(SET_CODING, &coding(921_600, [2, 2, 7])).await, 0);
    // As a flashing tool does it, with the port open.
    for which in [2, 1, 0] {
        assert_eq!(linux.tell(lines(which), &[]).await, 0);
    }
    assert_eq!(
        linux.tell([0x21, 0x23, 0xff, 0xff, 0, 0, 0, 0], &[]).await,
        0
    );
    assert_eq!(linux.tell([0x21, 0x23, 0, 0, 0, 0, 0, 0], &[]).await, 0);
    assert_eq!(linux.tell(SET_CODING, &coding(1, [0, 0, 8])).await, -32);
    assert_eq!(linux.tell(SET_CODING, &coding(9600, [3, 0, 8])).await, -32);
    assert_eq!(linux.tell(SET_CODING, &coding(9600, [0, 0, 9])).await, -32);
    assert_eq!(linux.tell(SET_CODING, &[1, 2]).await, -32);
    let now = linux.ask([0xa1, 0x21, 0, 0, 0, 0, 7, 0]).await.unwrap();
    assert_eq!(now, coding(1, [0, 0, 8]), "what was asked for last");
    for wait in &waits {
        assert!(linux.taken_back(*wait).await);
    }
    assert_eq!(linux.tell(lines(0), &[]).await, 0);
    assert_eq!(linux.tell(SET_CODING, &coding(300, [0, 0, 8])).await, 0);
    linux.open().await;
    assert_eq!(linux.tell(lines(1), &[]).await, 0);
    assert_eq!(
        *told.lock().unwrap(),
        [
            "open 115200 8 None One 0 0",
            "115200 8 None One 1 1",
            "921600 7 Even Two 1 1",
            "921600 7 Even Two 0 1",
            "921600 7 Even Two 1 0",
            "921600 7 Even Two 0 0",
            "hold true",
            "hold false",
            "open 300 8 None One 0 0",
            "300 8 None One 1 0",
        ]
    );
}

#[tokio::test]
async fn what_was_answered_cannot_be_taken_back() {
    let (mut linux, _) = Linux::of(MadeUp::Echo);
    let waits = linux.open().await;
    let wrote = linux.submit(BYTES, Way::Out(b"hello"), [0; 8]).await;
    let mut read = None;
    for _ in 0..2 {
        let answer = linux.hear().await;
        if answer.number != wrote {
            read = Some(answer.number);
            assert_eq!(linux.bytes(answer.len).await, b"hello");
        }
    }
    assert_eq!(read, Some(waits[1]));
    assert!(!linux.taken_back(waits[1]).await);
    assert!(!linux.taken_back(wrote).await);
    assert!(linux.taken_back(waits[2]).await);
    linux.submit(BYTES, Way::Out(b"again"), [0; 8]).await;
    let numbers = [linux.hear().await.number];
    // Not for the one that was taken back.
    assert!(!numbers.contains(&waits[2]));
}

/// Linux does so when it gives a command up before it has sent it.
#[tokio::test]
async fn a_command_may_be_taken_back_before_it_comes() {
    let (mut linux, _served) = Linux::of(MadeUp::Endless);
    linux.submit(NOTES, Way::In(10), [0; 8]).await;
    let first = linux.submit(BYTES, Way::In(4), [0; 8]).await;
    let answer = linux.hear().await;
    assert_eq!((answer.kind, answer.number, answer.len), (3, first, 4));
    linux.bytes(4).await;

    linux.number += 2;
    let (late, by) = (linux.number - 1, linux.number);
    linux.say(&unlink(by, late)).await;
    linux.silence().await;
    linux.say(&submit(late, BYTES, Way::In(4), [0; 8])).await;
    let answer = linux.hear().await;
    assert_eq!((answer.kind, answer.number, answer.status), (4, by, -104));
    // It is not answered itself, and what comes after it is.
    linux.silence().await;
    let next = linux.submit(BYTES, Way::In(4), [0; 8]).await;
    let answer = linux.hear().await;
    assert_eq!((answer.kind, answer.number), (3, next));
    assert_eq!(linux.bytes(4).await, [4, 5, 6, 7]);

    // Nor does it hold any number of those that never come.
    let (mut linux, served) = Linux::of(MadeUp::Stuck);
    linux.submit(NOTES, Way::In(10), [0; 8]).await;
    for of in 0..200 {
        if linux.stream.write_all(&unlink(1, 1000 + of)).await.is_err() {
            break;
        }
    }
    let ended = timeout(PATIENCE, served).await.expect("it ends").unwrap();
    assert_eq!(ended.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// Linux gives up what it asked the device before this one, when this one has its place.
#[tokio::test]
async fn a_command_of_the_device_before_is_given_up_at_once() {
    let (mut linux, _served) = Linux::of(MadeUp::Endless);
    linux.number = 40;
    assert!(linux.taken_back(37).await);
    linux.submit(NOTES, Way::In(10), [0; 8]).await;
    assert!(linux.taken_back(38).await);
    let read = linux.submit(BYTES, Way::In(4), [0; 8]).await;
    assert_eq!(linux.hear().await.number, read);
}

#[tokio::test]
async fn who_does_not_read_stops_only_the_port() {
    let (mut linux, _) = Linux::of(MadeUp::Endless);
    let waits = linux.open().await;
    let mut next = 0u8;
    for wait in &waits[1..] {
        let answer = linux.hear().await;
        assert_eq!((answer.number, answer.len), (*wait, 128));
        for byte in linux.bytes(128).await {
            assert_eq!(byte, next);
            next = next.wrapping_add(1);
        }
    }
    // No program reads, so Linux asks for no more, and gets none.
    linux.silence().await;
    assert_eq!(linux.tell(lines(3), &[]).await, 0);
    // It goes on where it was.
    linux.submit(BYTES, Way::In(128), [0; 8]).await;
    assert_eq!(linux.hear().await.len, 128);
    assert_eq!(linux.bytes(128).await[0], next);
}

#[tokio::test]
async fn a_port_that_takes_nothing_stops_only_itself() {
    let (mut linux, _) = Linux::of(MadeUp::Stuck);
    let waits = linux.open().await;
    // As much as Linux has on the way at most.
    let mut writes = Vec::new();
    for _ in 0..16 {
        writes.push(linux.submit(BYTES, Way::Out(&[7; 1280]), [0; 8]).await);
    }
    assert_eq!(linux.tell(lines(3), &[]).await, 0);
    linux.silence().await;
    for of in waits.iter().chain(&writes) {
        assert!(linux.taken_back(*of).await);
    }
}

#[tokio::test]
async fn nobody_has_it_hold_more_than_a_little() {
    // More bytes than it holds.
    let (mut linux, served) = Linux::of(MadeUp::Stuck);
    linux.open().await;
    for number in 0..5 {
        let write = submit(100 + number, BYTES, Way::Out(&[0; 16 << 10]), [0; 8]);
        let _ = linux.stream.write_all(&write).await;
    }
    let error = served.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("bytes at once"), "{error}");

    // More commands.
    let (mut linux, served) = Linux::of(MadeUp::Stuck);
    for number in 0..200 {
        let _ = linux
            .stream
            .write_all(&submit(number, BYTES, Way::In(128), [0; 8]))
            .await;
    }
    let error = served.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("commands at once"), "{error}");

    // Questions without an end, whose answers nobody takes.
    let (mut linux, served) = Linux::of(MadeUp::Stuck);
    let question = submit(1, 0, Way::In(255), [0x80, 6, 0, 2, 0, 0, 0xff, 0]);
    for _ in 0..2000 {
        if linux.stream.write_all(&question).await.is_err() {
            break;
        }
    }
    let error = served.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("does not take"), "{error}");
}

#[tokio::test]
async fn what_linux_never_says_ends_it() {
    let mut iso = submit(1, BYTES, Way::In(128), [0; 8]);
    iso[35] = 8;
    let mut sideways = submit(1, BYTES, Way::In(128), [0; 8]);
    sideways[15] = 2;
    let long = submit(1, BYTES, Way::In(1 << 20), [0; 8]);
    let mut huge = submit(1, BYTES, Way::Out(&[]), [0; 8]);
    huge[24..28].copy_from_slice(&u32::MAX.to_be_bytes());
    let elsewhere = submit(1, 9, Way::In(8), [0; 8]);
    let noted = submit(1, NOTES, Way::Out(b"x"), [0; 8]);
    let mut other = unlink(1, 2);
    other[3] = 5;
    for (what, command) in [
        ("set times", iso),
        ("direction", sideways),
        ("bytes", long),
        ("bytes", huge),
        ("endpoint", elsewhere),
        ("endpoint", noted),
        ("command", other),
    ] {
        let (mut linux, served) = Linux::of(MadeUp::Echo);
        linux.say(&command).await;
        let error = timeout(PATIENCE, served)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(what), "{error}");
    }
}

/// A connection as it goes when a program opens the port, says something and closes it.
fn conversation() -> Vec<u8> {
    let mut all = submit(1, 0, Way::In(18), [0x80, 6, 0, 1, 0, 0, 18, 0]);
    all.extend(submit(2, 0, Way::Out(&coding(9600, [0, 0, 8])), SET_CODING));
    all.extend(submit(3, NOTES, Way::In(10), [0; 8]));
    all.extend(submit(4, BYTES, Way::In(128), [0; 8]));
    all.extend(submit(5, 0, Way::Out(&[]), lines(3)));
    all.extend(submit(6, BYTES, Way::Out(b"hello"), [0; 8]));
    all.extend(unlink(7, 4));
    all.extend(unlink(8, 3));
    all
}

async fn ends(bytes: &[u8]) -> io::Result<()> {
    let (mut linux, served) = Linux::of(MadeUp::Echo);
    // It is hung up on in the middle, or all is taken. Either way nothing waits.
    let _ = timeout(PATIENCE, async {
        let (mut from, mut to) = tokio::io::split(&mut linux.stream);
        let mut answers = Vec::new();
        tokio::join!(
            async {
                let _ = to.write_all(bytes).await;
                let _ = to.shutdown().await;
            },
            from.read_to_end(&mut answers)
        )
    })
    .await
    .expect("it ends");
    served.await.expect("it does not panic")
}

#[tokio::test]
async fn a_stream_may_end_anywhere() {
    let all = conversation();
    // Where a command ends, the end is one.
    let mut whole = vec![0];
    for command in [48, 55, 48, 48, 48, 53, 48, 48] {
        whole.push(whole.last().unwrap() + command);
    }
    assert_eq!(whole.last(), Some(&all.len()));
    for len in 0..=all.len() {
        assert_eq!(
            ends(&all[..len]).await.is_ok(),
            whole.contains(&len),
            "{len}"
        );
    }
}

#[tokio::test]
async fn nonsense_only_ends_it() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let all = conversation();
    for _ in 0..2000 {
        // A conversation with some of its bytes changed goes further than noise does.
        let mut bytes = all.clone();
        for _ in 0..1 + random() % 4 {
            let at = random() as usize % bytes.len();
            bytes[at] = random() as u8;
        }
        let _ = ends(&bytes).await;
    }
    for _ in 0..200 {
        let bytes: Vec<u8> = (0..300).map(|_| random() as u8).collect();
        assert!(ends(&bytes).await.is_err());
    }
}

/// A port that is there no more, or that another program has.
struct Broken(bool);

impl Port for Broken {
    type Line = io::Cursor<Vec<u8>>;

    fn open(&mut self, _: &Settings) -> io::Result<Self::Line> {
        match self.0 {
            true => Ok(io::Cursor::new(Vec::new())),
            false => Err(io::ErrorKind::ResourceBusy.into()),
        }
    }

    fn set(&mut self, _: &Settings) -> io::Result<()> {
        Ok(())
    }

    fn hold(&mut self, _: bool) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_port_that_goes_takes_the_adapter_along() {
    for (opens, kind) in [
        (true, io::ErrorKind::BrokenPipe),
        (false, io::ErrorKind::ResourceBusy),
    ] {
        let (mut linux, served) = Linux::with(Broken(opens), MadeUp::Echo.identity());
        linux.submit(NOTES, Way::In(10), [0; 8]).await;
        linux.submit(BYTES, Way::In(128), [0; 8]).await;
        let error = timeout(PATIENCE, served)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), kind);
    }
}

#[test]
fn made_up_ports_go_by_their_names() {
    for port in [MadeUp::Echo, MadeUp::Endless, MadeUp::Stuck] {
        assert_eq!(port.identity().serial.parse(), Ok(port));
    }
    assert!("Echo ".parse::<MadeUp>().is_err());
}

#[test]
fn it_is_named_as_linux_names_such_adapters() {
    let link = |maker: &str, name: &str, serial: &str| {
        let identity = Identity {
            vendor: 1,
            product: 2,
            maker: maker.to_owned(),
            name: name.to_owned(),
            serial: serial.to_owned(),
            interface: 0,
        };
        identity.link()
    };
    let arduino = link("Arduino (www.arduino.cc)", "0043", "7543");
    assert_eq!(arduino, "usb-Arduino__www.arduino.cc__0043_7543-if00");
    assert_eq!(
        link(" FTDI ", "FT232R  USB UART", "A5/../0"),
        "usb-FTDI_FT232R_USB_UART_A5_.._0-if00"
    );
    assert_eq!(link("Maker", "", ""), "usb-Maker_0002-if00");
    // One that Linux has another driver for, and that does not say who made it.
    let bare = Identity {
        vendor: 0x1a86,
        product: 0x7523,
        maker: String::new(),
        name: "USB Serial".to_owned(),
        serial: String::new(),
        interface: 0,
    };
    assert_eq!(bare.link(), "usb-1a86_USB_Serial-if00-port0");
    let second = Identity {
        vendor: 0x0403,
        interface: 1,
        ..bare
    };
    assert_eq!(second.link(), "usb-0403_USB_Serial-if01-port0");
}
