//! The same for Unix sockets and for named pipes: what the rest of hideCore counts on.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

/// A place that nobody else has.
fn place(name: &str) -> PathBuf {
    let name = format!("test-{}-{name}", std::process::id());
    if cfg!(windows) {
        format!(r"\\.\pipe\hidecore-{name}").into()
    } else {
        std::env::temp_dir().join(name)
    }
}

fn many(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

/// Longer than anything here takes.
const LONG: Duration = Duration::from_secs(20);

#[test]
fn one_way_ends_and_the_other_goes_on() {
    let (mut one, mut other) = BlockingStream::pair().unwrap();
    // More than waits on the way, from a clone.
    let sent = many(300_000);
    let mut writer = one.try_clone().unwrap();
    let bytes = sent.clone();
    let writing = std::thread::spawn(move || {
        writer.write_all(&bytes).unwrap();
        writer.shutdown(Shutdown::Write).unwrap();
        writer
    });
    let mut got = Vec::new();
    other.read_to_end(&mut got).unwrap();
    assert!(got == sent);
    // It stays the end, however often one asks.
    assert_eq!(other.read(&mut [0; 8]).unwrap(), 0);
    let mut writer = writing.join().unwrap();
    assert_eq!(
        writer.write(b"more").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    other.write_all(b"answer").unwrap();
    drop(other);
    let mut answer = String::new();
    one.read_to_string(&mut answer).unwrap();
    assert_eq!(answer, "answer");
}

#[test]
fn writing_nothing_is_not_the_end() {
    let (mut one, mut other) = BlockingStream::pair().unwrap();
    assert_eq!(one.write(b"").unwrap(), 0);
    one.write_all(b"after").unwrap();
    let mut got = [0; 5];
    other.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"after");
}

#[test]
fn both_ways_at_once() {
    let (mut one, mut other) = BlockingStream::pair().unwrap();
    let mut reader = one.try_clone().unwrap();
    // It waits to read while this very end is written to.
    let reading = std::thread::spawn(move || {
        let mut got = [0; 4];
        reader.read_exact(&mut got).unwrap();
        got
    });
    std::thread::sleep(Duration::from_millis(50));
    one.write_all(b"ping").unwrap();
    let mut got = [0; 4];
    other.read_exact(&mut got).unwrap();
    other.write_all(&got).unwrap();
    assert_eq!(&reading.join().unwrap(), b"ping");
}

#[test]
fn a_read_ends_from_another_thread_and_the_other_end_hears_of_it() {
    let (one, mut other) = BlockingStream::pair().unwrap();
    let mut reader = one.try_clone().unwrap();
    let reading = std::thread::spawn(move || reader.read(&mut [0; 8]).unwrap());
    std::thread::sleep(Duration::from_millis(50));
    let begin = Instant::now();
    one.shutdown(Shutdown::Both).unwrap();
    assert_eq!(reading.join().unwrap(), 0);
    // `one` is still there.
    assert_eq!(other.read(&mut [0; 8]).unwrap(), 0);
    assert!(begin.elapsed() < LONG);
}

#[test]
fn patience_ends() {
    let (one, mut other) = BlockingStream::pair().unwrap();
    other
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let error = other.read(&mut [0; 8]).unwrap_err();
    assert!(
        matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
        "{error:?}"
    );
    // Nothing is lost by it.
    other.set_read_timeout(None).unwrap();
    (&one).write_all(b"late").unwrap();
    let mut got = [0; 4];
    other.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"late");
}

#[test]
fn patience_with_one_that_does_not_read_ends_too() {
    let (mut one, _other) = BlockingStream::pair().unwrap();
    one.set_write_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let error = one.write_all(&[b'x'; 8 << 20]).unwrap_err();
    assert!(
        matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
        "{error:?}"
    );
}

#[test]
fn what_was_said_last_is_read_after_its_end_is_gone() {
    let (mut one, mut other) = BlockingStream::pair().unwrap();
    one.write_all(b"goodbye").unwrap();
    drop(one);
    let mut got = String::new();
    other.read_to_string(&mut got).unwrap();
    assert_eq!(got, "goodbye");
    let error = other.write_all(&many(300_000)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn nobody_listens() {
    let error = BlockingStream::connect(place("nobody")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    // Nor in a file.
    let file = std::env::temp_dir().join(format!("hidecore-ipc-{}", std::process::id()));
    std::fs::write(&file, "text").unwrap();
    assert!(BlockingStream::connect(&file).is_err());
    std::fs::remove_file(file).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn tokio_does_the_same() {
    let (mut one, mut other) = pair().unwrap();
    let sent = many(300_000);
    let (mut there, mut back) = (Vec::new(), Vec::new());
    tokio::try_join!(
        async {
            one.write_all(&sent).await?;
            one.shutdown().await?;
            one.read_to_end(&mut back).await
        },
        async {
            other.read_to_end(&mut there).await?;
            other.write_all(b"").await?;
            other.write_all(b"answer").await?;
            other.shutdown().await?;
            Ok(0)
        },
    )
    .unwrap();
    assert!(there == sent);
    assert_eq!(back, b"answer");
    assert!(one.write_all(b"more").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_tokio_has_ends_from_outside() {
    let (one, mut other) = BlockingStream::pair().unwrap();
    let stopper = one.try_clone().unwrap();
    let mut one = adopt(one).unwrap();
    let reading = tokio::spawn(async move { one.read(&mut [0; 8]).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    stopper.shutdown(Shutdown::Both).unwrap();
    let read = tokio::time::timeout(LONG, reading).await.unwrap().unwrap();
    assert_eq!(read.unwrap(), 0);
    assert_eq!(other.read(&mut [0; 8]).unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_stream_is_the_end_for_the_other() {
    let (mut one, mut other) = pair().unwrap();
    // It has begun to wait for what never comes.
    let mut nothing = [0; 8];
    let waiting = tokio::time::timeout(Duration::from_millis(50), one.read(&mut nothing));
    assert!(waiting.await.is_err());
    one.write_all(b"goodbye").await.unwrap();
    drop(one);
    let mut got = String::new();
    let read = tokio::time::timeout(LONG, other.read_to_string(&mut got)).await;
    read.unwrap().unwrap();
    assert_eq!(got, "goodbye");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_has_many_clients_at_once() {
    const CLIENTS: usize = 100;
    let path = place("many");
    let mut listener = Listener::bind(&path).unwrap();
    // A second one of the name fails, and leaves the first alone.
    let error = Listener::bind(&path).err().expect("it is taken");
    assert!(error.to_string().contains("another hidecored"), "{error}");
    tokio::spawn(async move {
        loop {
            let mut client = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut said = Vec::new();
                client.read_to_end(&mut said).await.unwrap();
                client.write_all(&said).await.unwrap();
                client.shutdown().await.unwrap();
            });
        }
    });
    let clients: Vec<_> = (0..CLIENTS)
        .map(|n| {
            let path = path.clone();
            let ask = move || {
                let mut client = BlockingStream::connect(&path).unwrap();
                client.write_all(&many(n * 1000)).unwrap();
                client.shutdown(Shutdown::Write).unwrap();
                let mut answer = Vec::new();
                client.read_to_end(&mut answer).unwrap();
                assert!(answer == many(n * 1000), "client {n}");
            };
            std::thread::spawn(ask)
        })
        .collect();
    for client in clients {
        tokio::task::spawn_blocking(|| client.join().unwrap())
            .await
            .unwrap();
    }
    let mut client = connect(&path).await.unwrap();
    client.write_all(b"hello").await.unwrap();
    client.shutdown().await.unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).await.unwrap();
    assert_eq!(answer, "hello");
    forget(&path).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_is_free_once_its_listener_is_gone() {
    let path = place("again");
    for _ in 0..3 {
        let mut listener = Listener::bind(&path).unwrap();
        let (client, server) = tokio::join!(connect(&path), listener.accept());
        drop((client.unwrap(), server.unwrap(), listener));
        // tokio lets go of it a moment later.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    forget(&path).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn only_the_user_opens_it() {
    use std::os::unix::fs::PermissionsExt;

    let path = place("mode");
    let _listener = Listener::bind(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    forget(&path).unwrap();
}

#[test]
fn the_end_right_behind_what_came_before_it() {
    for len in [1, 5, 64, 100, 70_000] {
        let (mut one, mut other) = BlockingStream::pair().unwrap();
        let sent = many(len);
        let bytes = sent.clone();
        let writing = std::thread::spawn(move || {
            one.write_all(&bytes).unwrap();
            one.shutdown(Shutdown::Write).unwrap();
            one
        });
        // All of it waits by now, where there is room.
        std::thread::sleep(Duration::from_millis(20));
        let mut got: Vec<u8> = Vec::new();
        let mut buffer = [0; 64];
        loop {
            match other.read(&mut buffer).unwrap() {
                0 => break,
                read => got.extend(&buffer[..read]),
            }
        }
        assert!(got == sent, "{len}");
        drop(writing.join().unwrap());
    }
}

#[test]
fn who_waits_can_listen_too() {
    let path = place("waits");
    let mut listener = BlockingListener::bind(&path).unwrap();
    // Nobody else gets the name.
    assert!(BlockingListener::bind(&path).is_err());
    let answers = std::thread::spawn(move || {
        for _ in 0..3 {
            let mut client = listener.accept().unwrap();
            let mut said = String::new();
            client.read_to_string(&mut said).unwrap();
            client.write_all(said.to_uppercase().as_bytes()).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
        }
        listener
    });
    // Two that come together, and one after them.
    let mut two: Vec<_> = (0..2)
        .map(|_| BlockingStream::connect(&path).unwrap())
        .collect();
    let answer = |mut client: BlockingStream, word: &str| {
        client.write_all(word.as_bytes()).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        answer
    };
    assert_eq!(answer(two.remove(0), "one"), "ONE");
    assert_eq!(answer(two.remove(0), "two"), "TWO");
    assert_eq!(
        answer(BlockingStream::connect(&path).unwrap(), "three"),
        "THREE"
    );
    drop(answers.join().unwrap());
    forget(&path).unwrap();
}
