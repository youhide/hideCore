//! What the decision promises (ADR 0045, "Before it is released"), tried over real sockets, by a
//! network that means harm.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hidecore_peers::door::{AT_ONCE, Asked, Caller, Door, FROM_ONE, HANDSHAKE, Networks};
use hidecore_peers::key::{InMemory, Key, PublicKey};
use hidecore_peers::page::{FAILED, Page};
use hidecore_peers::pairing::{About, Paired, Pairing};
use hidecore_peers::pairs::{Forgetful, Guest, May, Pairs, Rights};
use hidecore_peers::tls::{Anybody, For, Whom, call, sender};
use hidecore_peers::{Error, tls};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls;

const SOON: Duration = Duration::from_secs(5);

fn new_key() -> Arc<dyn Key> {
    Arc::new(InMemory::new().unwrap().0)
}

fn about(name: &str) -> About {
    About {
        name: name.into(),
        at: vec!["10.0.0.5".into(), "pc.local".into()],
    }
}

/// A page of a sender's that is open.
fn open_page() -> Page {
    let page = Page::default();
    page.open();
    page
}

/// A computer that lets others build.
struct Desktop {
    pairs: Arc<Pairs>,
    page: Page,
    asked: mpsc::Receiver<Asked>,
    at: SocketAddr,
    /// How often something of a caller's reached what works for it.
    reached: Arc<AtomicUsize>,
    serving: JoinHandle<()>,
    _folder: tempfile::TempDir,
}

impl Desktop {
    async fn new() -> Self {
        Self::near("127.0.0.0").await
    }

    async fn near(network: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("pairs.json");
        let (pairs, _) = Pairs::open(Arc::new(Forgetful::default()), &file, "desktop").unwrap();
        let (pairs, page) = (Arc::new(pairs), Page::default());
        let (tell, asked) = mpsc::channel(1);
        let networks = Networks::new([(network.parse().unwrap(), 8)]);
        let networks = Arc::new(RwLock::new(networks));
        let door = Door::new(
            pairs.clone(),
            page.clone(),
            tell,
            || about("desktop"),
            networks,
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let at = listener.local_addr().unwrap();
        let reached = Arc::new(AtomicUsize::new(0));
        let count = reached.clone();
        // It says back what it hears.
        let work = move |mut caller: Caller| {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                let mut heard = [0; 64];
                while let Ok(length @ 1..) = caller.stream.read(&mut heard).await {
                    let _ = caller.stream.write_all(&heard[..length]).await;
                    let _ = caller.stream.flush().await;
                }
            }
        };
        let serving = tokio::spawn(Arc::new(door).serve(listener, work));
        Self {
            pairs,
            page,
            asked,
            at,
            reached,
            serving,
            _folder: folder,
        }
    }

    fn key(&self) -> PublicKey {
        self.pairs.key().public()
    }

    fn know(&self, key: &Arc<dyn Key>) {
        let guest = Guest {
            key: key.public(),
            name: "laptop".into(),
            rights: Rights::default(),
        };
        self.pairs.let_in(self.key(), guest).unwrap();
    }

    fn guests(&self) -> usize {
        self.pairs.list().guests.len()
    }

    /// Calls it for work, and has one word come back.
    async fn work(&self, key: &Arc<dyn Key>) -> std::io::Result<TlsStream<TcpStream>> {
        let stream = TcpStream::connect(self.at).await?;
        let config = sender(key.clone(), Arc::new(self.key()), For::Work);
        let mut stream = call(config, stream).await?;
        echoes(&mut stream).await?;
        Ok(stream)
    }

    /// Asks it to be paired, until the digits are there.
    async fn pair(&self, key: &Arc<dyn Key>) -> Result<Pairing<TlsStream<TcpStream>>, Error> {
        self.pair_at(key, &open_page()).await
    }

    async fn pair_at(
        &self,
        key: &Arc<dyn Key>,
        page: &Page,
    ) -> Result<Pairing<TlsStream<TcpStream>>, Error> {
        let stream = TcpStream::connect(self.at).await?;
        let stream = call(sender(key.clone(), Arc::new(Anybody), For::Pairing), stream).await?;
        Pairing::calling(stream, key.public(), page).await
    }

    async fn asked(&mut self) -> Asked {
        timeout(SOON, self.asked.recv()).await.unwrap().unwrap()
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

async fn echoes(stream: &mut TlsStream<TcpStream>) -> std::io::Result<()> {
    stream.write_all(b"word").await?;
    stream.flush().await?;
    let mut heard = [0; 4];
    timeout(SOON, stream.read_exact(&mut heard)).await??;
    assert_eq!(&heard, b"word");
    Ok(())
}

/// Whether nothing comes but these bytes.
async fn ended_after(stream: &mut TlsStream<TcpStream>, bytes: usize) -> bool {
    let mut all = Vec::new();
    let _ = timeout(SOON, stream.read_to_end(&mut all)).await.unwrap();
    all.len() == bytes
}

async fn ended(stream: &mut TlsStream<TcpStream>) -> bool {
    let mut more = [0; 16];
    matches!(
        timeout(SOON, stream.read(&mut more)).await,
        Ok(Ok(0) | Err(_))
    )
}

#[tokio::test]
async fn two_become_a_pair_and_work() {
    let mut desktop = Desktop::new().await;
    let laptop = new_key();
    assert!(desktop.work(&laptop).await.is_err());
    desktop.page.open();
    let pairing = desktop.pair(&laptop).await.unwrap();
    let asked = desktop.asked().await;
    assert_eq!(asked.digits, pairing.digits());
    asked.answer.send(true).unwrap();
    let paired = pairing
        .decide(async { true }, &about("laptop"), Ok)
        .await
        .unwrap();
    let expected = Paired {
        key: desktop.key(),
        about: about("desktop"),
    };
    assert_eq!(paired, expected);
    let guest = asked.done.await.unwrap().unwrap();
    assert_eq!((&guest.name[..], guest.rights.may), ("laptop", May::Build));
    assert!(!desktop.page.is_open());
    desktop.work(&laptop).await.unwrap();
}

/// 1. Whoever stands between the two has a key of its own on each side.
#[tokio::test]
async fn who_stands_in_between_makes_the_digits_differ() {
    let mut desktop = Desktop::new().await;
    // One try in a million fits. These many are allowed by a page that is opened again and again.
    for _ in 0..50 {
        desktop.page.open();
        let (laptop, harm) = (new_key(), new_key());
        let (theirs, ours) = tokio::io::duplex(4096);
        // To the laptop it is the desktop, to the desktop the laptop, with the best that it can do: honest
        // on both sides.
        let to_laptop = async {
            let config = tls::builder(harm.clone(), Arc::new(Anybody), For::Pairing);
            let stream = tokio_rustls::TlsAcceptor::from(config).accept(ours).await?;
            Pairing::called(stream, harm.public(), &open_page()).await
        };
        let at_laptop = async {
            let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
            Pairing::calling(call(config, theirs).await?, laptop.public(), &open_page()).await
        };
        let (at_laptop, _to_laptop, to_desktop) =
            tokio::join!(at_laptop, to_laptop, desktop.pair(&harm));
        let _to_desktop = to_desktop.unwrap();
        let asked = desktop.asked().await;
        assert_ne!(at_laptop.unwrap().digits(), asked.digits);
    }
    assert_eq!(desktop.guests(), 0);
}

/// 1. It passes on what each side says, byte by byte.
#[tokio::test]
async fn what_is_passed_on_does_not_fit() {
    let mut desktop = Desktop::new().await;
    desktop.page.open();
    let (laptop, harm) = (new_key(), new_key());
    let (theirs, ours) = tokio::io::duplex(4096);
    let at_laptop = async {
        let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
        Pairing::calling(call(config, theirs).await?, laptop.public(), &open_page()).await
    };
    let between = async {
        let config = tls::builder(harm.clone(), Arc::new(Anybody), For::Pairing);
        let mut laptop = tokio_rustls::TlsAcceptor::from(config).accept(ours).await?;
        let stream = TcpStream::connect(desktop.at).await?;
        let config = sender(harm.clone(), Arc::new(Anybody), For::Pairing);
        let mut desktop = call(config, stream).await?;
        tokio::io::copy_bidirectional(&mut laptop, &mut desktop).await
    };
    tokio::select! {
        at_laptop = at_laptop => assert!(matches!(at_laptop, Err(Error::BrokeOff))),
        between = between => panic!("{between:?}"),
    }
    assert_eq!(desktop.asked().await.answer.send(true), Ok(()));
    assert_eq!(desktop.guests(), 0);
}

/// 1. A number that is chosen after the other's was seen, so that the digits fit.
#[tokio::test]
async fn a_number_cannot_be_chosen_late() {
    let (laptop, harm) = (new_key(), new_key());
    let (theirs, ours) = tokio::io::duplex(4096);
    let at_laptop = async {
        let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
        Pairing::calling(call(config, theirs).await?, laptop.public(), &open_page()).await
    };
    let harm = async {
        let config = tls::builder(harm, Arc::new(Anybody), For::Pairing);
        let mut stream = tokio_rustls::TlsAcceptor::from(config).accept(ours).await?;
        stream.write_all(&[0; 32]).await?;
        stream.flush().await?;
        let mut number = [0; 32];
        stream.read_exact(&mut number).await?;
        // Any it likes, for it has seen the laptop's now.
        stream.write_all(&[1; 32]).await?;
        stream.flush().await?;
        std::io::Result::Ok(stream)
    };
    let (at_laptop, _harm) = tokio::join!(at_laptop, harm);
    assert!(matches!(at_laptop, Err(Error::BrokeOff)));
}

/// 3 and 5 of the order of a pairing: nothing is kept before each has the other's yes.
#[tokio::test]
async fn one_yes_is_no_pair() {
    let mut desktop = Desktop::new().await;
    let laptop = new_key();

    // The desktop's user says no.
    desktop.page.open();
    let pairing = desktop.pair(&laptop).await.unwrap();
    let asked = desktop.asked().await;
    asked.answer.send(false).unwrap();
    let paired = pairing.decide(async { true }, &about("laptop"), Ok).await;
    assert!(matches!(paired, Err(Error::TheySaidNo)), "{paired:?}");
    assert!(matches!(asked.done.await.unwrap(), Err(Error::WeSaidNo)));

    // The laptop's says no, while the desktop's thinks. It is told without its answer.
    let pairing = desktop.pair(&laptop).await.unwrap();
    let asked = desktop.asked().await;
    let paired = pairing.decide(async { false }, &about("laptop"), Ok).await;
    assert!(matches!(paired, Err(Error::WeSaidNo)), "{paired:?}");
    let done = timeout(SOON, asked.done).await.unwrap().unwrap();
    assert!(matches!(done, Err(Error::TheySaidNo)), "{done:?}");

    assert_eq!(desktop.guests(), 0);
    assert!(desktop.work(&laptop).await.is_err());
}

#[tokio::test]
async fn a_page_that_is_closed_is_a_no() {
    let mut desktop = Desktop::new().await;
    desktop.page.open();
    let pairing = desktop.pair(&new_key()).await.unwrap();
    let asked = desktop.asked().await;
    let page = desktop.page.clone();
    let laptop = about("laptop");
    let (paired, ()) = tokio::join!(pairing.decide(async { true }, &laptop, Ok), async {
        // The laptop's yes is there already.
        tokio::time::sleep(Duration::from_millis(100)).await;
        page.close();
    });
    assert!(matches!(paired, Err(Error::TheySaidNo)), "{paired:?}");
    assert!(asked.answer.is_closed());
    assert_eq!(desktop.guests(), 0);
}

/// Somebody said yes, thinks again and closes the page, before the other has said anything.
#[tokio::test]
async fn a_yes_is_taken_back_by_closing_the_page() {
    let mut desktop = Desktop::new().await;
    for anew in [false, true] {
        desktop.page.open();
        let laptop = new_key();
        let pairing = desktop.pair(&laptop).await.unwrap();
        let asked = desktop.asked().await;
        asked.answer.send(true).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        if anew {
            desktop.page.open();
        } else {
            desktop.page.close();
        }
        let done = timeout(SOON, asked.done).await.unwrap().unwrap();
        assert!(matches!(done, Err(Error::NotNow)), "{done:?}");
        let paired = pairing.decide(async { true }, &about("laptop"), Ok).await;
        assert!(paired.is_err());
        assert!(desktop.work(&laptop).await.is_err());
    }
    // The same at the laptop.
    desktop.page.open();
    let page = open_page();
    let pairing = desktop.pair_at(&new_key(), &page).await.unwrap();
    let asked = desktop.asked().await;
    let laptop = about("laptop");
    let (paired, ()) = tokio::join!(pairing.decide(async { true }, &laptop, Ok), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        page.close();
    });
    assert!(matches!(paired, Err(Error::NotNow)), "{paired:?}");
    assert!(matches!(asked.done.await.unwrap(), Err(Error::TheySaidNo)));
    assert_eq!(desktop.guests(), 0);
}

/// Who is called knows the digits before the caller does, and leaves if they do not suit it.
#[tokio::test]
async fn who_breaks_off_when_it_knows_the_digits_has_had_its_try() {
    let (laptop, page) = (new_key(), open_page());
    for _ in 0..FAILED {
        let (theirs, ours) = tokio::io::duplex(4096);
        let harm = async {
            let config = tls::builder(new_key(), Arc::new(Anybody), For::Pairing);
            let mut stream = tokio_rustls::TlsAcceptor::from(config).accept(ours).await?;
            stream.write_all(&[0; 32]).await?;
            stream.flush().await?;
            stream.read_exact(&mut [0; 32]).await
        };
        let at_laptop = async {
            let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
            Pairing::calling(call(config, theirs).await?, laptop.public(), &page).await
        };
        let (at_laptop, _harm) = tokio::join!(at_laptop, harm);
        assert!(matches!(at_laptop, Err(Error::BrokeOff)));
    }
    assert!(!page.is_open(), "three tries are all there are");
}

/// Strangers that say nothing do not keep the page from who does.
#[tokio::test]
async fn a_silent_stranger_does_not_hold_the_page() {
    let mut desktop = Desktop::new().await;
    desktop.page.open();
    let mut silent = Vec::new();
    for _ in 0..3 {
        // Up to its number, and without any handshake.
        let stream = TcpStream::connect(desktop.at).await.unwrap();
        let config = sender(new_key(), Arc::new(Anybody), For::Pairing);
        silent.push(call(config, stream).await.unwrap());
    }
    let still = TcpStream::connect(desktop.at).await.unwrap();
    let _pairing = desktop.pair(&new_key()).await.unwrap();
    let asked = desktop.asked().await;
    // One that says it now is too late, and nobody is asked for it.
    silent[0].write_all(&[1; 32]).await.unwrap();
    assert!(ended_after(&mut silent[0], 32).await);
    drop(asked);
    desktop.page.close();
    silent[1].write_all(&[1; 32]).await.unwrap();
    assert!(ended_after(&mut silent[1], 32).await);
    assert!(desktop.asked.try_recv().is_err());
    drop(still);
}

#[tokio::test]
async fn a_connection_that_ends_after_a_yes_leaves_nothing() {
    let mut desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.page.open();
    // The laptop said yes, and is gone before the desktop's user answers.
    let stream = TcpStream::connect(desktop.at).await.unwrap();
    let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
    let mut stream = call(config, stream).await.unwrap();
    let mut head = [0; 32];
    stream.read_exact(&mut head).await.unwrap();
    stream.write_all(&[9; 32]).await.unwrap();
    stream.read_exact(&mut head).await.unwrap();
    let asked = desktop.asked().await;
    stream.write_all(&[1]).await.unwrap();
    stream.flush().await.unwrap();
    drop(stream);
    let done = timeout(SOON, asked.done).await.unwrap().unwrap();
    assert!(done.is_err(), "{done:?}");
    drop(asked.answer);

    // Both said yes, and the laptop never says who it is: it does not know that its yes came.
    let stream = TcpStream::connect(desktop.at).await.unwrap();
    let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
    let mut stream = call(config, stream).await.unwrap();
    stream.read_exact(&mut head).await.unwrap();
    stream.write_all(&[9; 32]).await.unwrap();
    stream.read_exact(&mut head).await.unwrap();
    let asked = desktop.asked().await;
    asked.answer.send(true).unwrap();
    stream.write_all(&[1]).await.unwrap();
    stream.flush().await.unwrap();
    let mut answer = [0];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(answer, [1]);
    drop(stream);
    let done = timeout(SOON, asked.done).await.unwrap().unwrap();
    assert!(done.is_err(), "{done:?}");
    assert_eq!(desktop.guests(), 0);
}

#[tokio::test]
async fn nobody_pairs_while_the_page_is_closed_or_after_three_tries() {
    let mut desktop = Desktop::new().await;
    assert!(desktop.pair(&new_key()).await.is_err());
    desktop.page.open();
    for _ in 0..FAILED {
        drop(desktop.pair(&new_key()).await.unwrap());
        let asked = desktop.asked().await;
        assert!(asked.done.await.unwrap().is_err());
    }
    assert!(!desktop.page.is_open());
    assert!(desktop.pair(&new_key()).await.is_err());
}

#[tokio::test]
async fn two_cannot_ask_at_once() {
    let mut desktop = Desktop::new().await;
    desktop.page.open();
    let _first = desktop.pair(&new_key()).await.unwrap();
    let _asked = desktop.asked().await;
    assert!(desktop.pair(&new_key()).await.is_err());
}

/// 2. Keys that are not known here.
#[tokio::test]
async fn only_keys_that_are_known_reach_anything() {
    let desktop = Desktop::new().await;
    let (laptop, stranger) = (new_key(), new_key());
    desktop.know(&laptop);
    assert!(desktop.work(&stranger).await.is_err());
    // One that another desktop knows.
    let other = Desktop::new().await;
    other.know(&stranger);
    other.work(&stranger).await.unwrap();
    assert!(desktop.work(&stranger).await.is_err());
    // An open page lets a stranger pair, not work.
    desktop.page.open();
    assert!(desktop.work(&stranger).await.is_err());
    assert_eq!(desktop.reached.load(Ordering::SeqCst), 0);
    desktop.work(&laptop).await.unwrap();
}

/// 2. The public half of a known key, by somebody who has not the other.
#[tokio::test]
async fn a_known_key_has_to_sign() {
    #[derive(Debug)]
    struct Pretends(PublicKey, Arc<dyn Key>);
    impl Key for Pretends {
        fn public(&self) -> PublicKey {
            self.0
        }
        fn sign(&self, message: &[u8]) -> std::io::Result<Vec<u8>> {
            self.1.sign(message)
        }
    }
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let pretends: Arc<dyn Key> = Arc::new(Pretends(laptop.public(), new_key()));
    assert!(desktop.work(&pretends).await.is_err());
    assert_eq!(desktop.reached.load(Ordering::SeqCst), 0);
}

/// 2. The laptop is as careful: it takes only the desktop that it knows.
#[tokio::test]
async fn a_builder_with_another_key_gets_nothing() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let stream = TcpStream::connect(desktop.at).await.unwrap();
    let config = sender(laptop, Arc::new(new_key().public()), For::Work);
    assert!(call(config, stream).await.is_err());
}

/// 2. Removed, also in the middle of its work.
#[tokio::test]
async fn who_is_removed_is_out_at_once() {
    let desktop = Desktop::new().await;
    let (laptop, other) = (new_key(), new_key());
    desktop.know(&laptop);
    desktop.know(&other);
    let mut working = desktop.work(&laptop).await.unwrap();
    let mut others = desktop.work(&other).await.unwrap();
    desktop.pairs.remove(&laptop.public()).unwrap();
    assert!(ended(&mut working).await);
    assert!(desktop.work(&laptop).await.is_err());
    echoes(&mut others).await.unwrap();
}

/// The same for one that may do less than before.
#[tokio::test]
async fn who_may_do_less_has_to_come_again() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let mut rights = Rights {
        private_networks: true,
        ..Rights::default()
    };
    desktop.pairs.give(&laptop.public(), rights).unwrap();
    let mut working = desktop.work(&laptop).await.unwrap();
    rights.private_networks = false;
    desktop.pairs.give(&laptop.public(), rights).unwrap();
    assert!(ended(&mut working).await);
    desktop.work(&laptop).await.unwrap();
}

/// The old key may have been copied: nothing goes on with it.
#[tokio::test]
async fn a_new_key_ends_what_the_old_one_let_in() {
    let mut desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    desktop.page.open();
    let mut working = desktop.work(&laptop).await.unwrap();
    let pairing = desktop.pair(&new_key()).await.unwrap();
    let asked = desktop.asked().await;
    asked.answer.send(true).unwrap();
    desktop.pairs.renew("desktop").unwrap();
    assert!(ended(&mut working).await);
    let paired = pairing.decide(async { true }, &about("laptop"), Ok).await;
    assert!(paired.is_err());
    timeout(SOON, &mut desktop.serving).await.unwrap().unwrap();
    assert!(!desktop.page.is_open());
    assert_eq!(desktop.guests(), 0);
}

/// 8. of the decision: turning it off ends what is there.
#[tokio::test]
async fn off_means_off() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let mut working = desktop.work(&laptop).await.unwrap();
    desktop.serving.abort();
    assert!(ended(&mut working).await);
    assert!(TcpStream::connect(desktop.at).await.is_err());
}

#[derive(Debug)]
struct NoCertificates;

impl rustls::client::danger::ServerCertVerifier for NoCertificates {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer,
        _: &[rustls::pki_types::CertificateDer],
        _: &rustls::pki_types::ServerName,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ED25519,
            rustls::SignatureScheme::RSA_PSS_SHA256,
        ]
    }
}

/// 2. Older TLS, no key at all, a certificate, no name of what it is for, and no TLS.
#[tokio::test]
async fn anything_but_our_tls_gets_nothing() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    desktop.page.open();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let loose = |version| {
        let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[version])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificates))
            .with_no_client_auth();
        config.alpn_protocols = vec![For::Work.name().to_vec()];
        config
    };
    let nameless = {
        let config = sender(laptop.clone(), Arc::new(desktop.key()), For::Work);
        let mut config = Arc::unwrap_or_clone(config);
        config.alpn_protocols.clear();
        config
    };
    let tries = [
        ("TLS 1.2", loose(&rustls::version::TLS12)),
        ("no key", loose(&rustls::version::TLS13)),
        ("no name", nameless),
    ];
    for (what, config) in tries {
        let stream = TcpStream::connect(desktop.at).await.unwrap();
        let gone = match call(Arc::new(config), stream).await {
            Ok(mut stream) => echoes(&mut stream).await.is_err(),
            Err(_) => true,
        };
        assert!(gone, "{what}");
    }
    for plain in [
        &b"GET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n"[..],
        b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n",
    ] {
        let mut stream = TcpStream::connect(desktop.at).await.unwrap();
        stream.write_all(plain).await.unwrap();
        let mut answer = Vec::new();
        let _ = timeout(SOON, stream.read_to_end(&mut answer))
            .await
            .unwrap();
        // At most TLS' own word that this is none.
        assert!(answer.len() <= 7, "{answer:?}");
    }
    assert_eq!(desktop.reached.load(Ordering::SeqCst), 0);
    desktop.work(&laptop).await.unwrap();
}

/// A connection taken up again would not ask for the key.
#[tokio::test]
async fn no_connection_is_taken_up_again() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let mut config = Arc::unwrap_or_clone(sender(laptop, Arc::new(desktop.key()), For::Work));
    config.resumption = rustls::client::Resumption::in_memory_sessions(8);
    config.enable_early_data = true;
    let config = Arc::new(config);
    for _ in 0..3 {
        let stream = TcpStream::connect(desktop.at).await.unwrap();
        let mut stream = call(config.clone(), stream).await.unwrap();
        echoes(&mut stream).await.unwrap();
        let tls = stream.get_ref().1;
        assert_eq!(tls.handshake_kind(), Some(rustls::HandshakeKind::Full));
        assert_eq!(tls.tls13_tickets_received(), 0);
    }
}

#[tokio::test]
async fn who_is_not_near_gets_no_byte() {
    let desktop = Desktop::near("10.0.0.0").await;
    let laptop = new_key();
    desktop.know(&laptop);
    assert!(desktop.work(&laptop).await.is_err());
    assert_eq!(desktop.reached.load(Ordering::SeqCst), 0);
}

/// Each connection is two files here, and systems begin with as few as 256.
#[cfg(unix)]
fn enough_files() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    let mut files = getrlimit(Resource::Nofile);
    if files.current.is_some_and(|now| now < 4096) {
        files.current = Some(files.maximum.map_or(4096, |most| most.min(4096)));
        setrlimit(Resource::Nofile, files).unwrap();
    }
}

#[cfg(windows)]
fn enough_files() {}

/// 2. A thousand at once, that say nothing. They take their few places and no more, and not for
/// long. One that is known still gets in from elsewhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thousand_at_once_stop_nobody_from_elsewhere() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    enough_files();
    let mut crowd = Vec::new();
    for _ in 0..1000 {
        crowd.push(TcpStream::connect(desktop.at).await.unwrap());
    }
    // macOS has no other address of its own without being asked for one.
    #[cfg(not(target_os = "macos"))]
    {
        let elsewhere = tokio::net::TcpSocket::new_v4().unwrap();
        elsewhere.bind("127.0.0.2:0".parse().unwrap()).unwrap();
        let stream = elsewhere.connect(desktop.at).await.unwrap();
        let config = sender(laptop.clone(), Arc::new(desktop.key()), For::Work);
        let mut stream = timeout(SOON, call(config, stream)).await.unwrap().unwrap();
        echoes(&mut stream).await.unwrap();
    }
    let mut open = 0;
    for stream in &mut crowd {
        let mut byte = [0];
        let gone = timeout(Duration::from_millis(5), stream.read(&mut byte)).await;
        open += usize::from(gone.is_err());
    }
    assert!(
        open <= FROM_ONE && FROM_ONE < AT_ONCE,
        "{open} are still open"
    );
    tokio::time::sleep(HANDSHAKE).await;
    desktop.work(&laptop).await.unwrap();
    for stream in &mut crowd {
        let gone = timeout(SOON, stream.read(&mut [0])).await.unwrap();
        assert!(!matches!(gone, Ok(1..)));
    }
}

/// All of them are there before the door looks at the first.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_burst_from_one_address_leaves_places_for_others() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    // Without a wait, nothing else runs on this one thread.
    let from = |last: u8| {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        let address = std::net::SocketAddr::from(([127, 0, 0, last], 0));
        socket.bind(&address.into()).unwrap();
        socket.connect(&desktop.at.into()).unwrap();
        std::net::TcpStream::from(socket)
    };
    let _crowd: Vec<_> = (0..AT_ONCE * 2).map(|_| from(1)).collect();
    let stream = from(2);
    stream.set_nonblocking(true).unwrap();
    let stream = TcpStream::from_std(stream).unwrap();
    let config = sender(laptop, Arc::new(desktop.key()), For::Work);
    let mut stream = timeout(SOON, call(config, stream)).await.unwrap().unwrap();
    echoes(&mut stream).await.unwrap();
}

/// Four computers, or one with four addresses, fill all places. One that was here before still
/// comes in from where it was.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_few_addresses_do_not_keep_a_paired_computer_out() {
    let desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let from = |last: usize| {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        let address = Ipv4Addr::new(127, 0, 0, last as u8);
        socket.bind((address, 0).into()).unwrap();
        socket.connect(desktop.at)
    };
    desktop.work(&laptop).await.unwrap();
    let mut crowd = Vec::new();
    for place in 0..AT_ONCE.div_ceil(FROM_ONE) + 1 {
        for _ in 0..FROM_ONE {
            crowd.push(from(10 + place).await.unwrap());
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    for _ in 0..hidecore_peers::door::FOR_KNOWN * 2 {
        desktop.work(&laptop).await.unwrap();
    }
    // The strangers have all the places that are theirs.
    let config = sender(laptop.clone(), Arc::new(desktop.key()), For::Work);
    assert!(call(config, from(99).await.unwrap()).await.is_err());
}

/// 5. Anything at all, at each place where something is read before a pair is known. For
/// hours with `HIDECORE_HARM_SECONDS`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn random_bytes_do_no_harm() {
    let seconds = std::env::var("HIDECORE_HARM_SECONDS").ok();
    let seconds = seconds.map_or(2, |seconds| seconds.parse().unwrap());
    let end = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut desktop = Desktop::new().await;
    let laptop = new_key();
    desktop.know(&laptop);
    let mut dice = Dice::new();
    let real = recorded(&laptop, desktop.key()).await;
    let (mut tries, mut asked) = (0, 0);
    while tokio::time::Instant::now() < end {
        desktop.page.open();
        // Bytes without a sense, and a real first message with some of them changed.
        let mut bytes = real.clone();
        if dice.below(4) == 0 {
            bytes = (0..dice.below(2000)).map(|_| dice.byte()).collect();
        } else {
            for _ in 0..=dice.below(8) {
                let at = dice.below(bytes.len());
                match dice.below(3) {
                    0 => bytes[at] = dice.byte(),
                    1 => drop(bytes.remove(at)),
                    _ => bytes.insert(at, dice.byte()),
                }
            }
        }
        let mut stream = TcpStream::connect(desktop.at).await.unwrap();
        let _ = stream.write_all(&bytes).await;
        let _ = stream.shutdown().await;
        let mut answer = Vec::new();
        let _ = timeout(SOON, stream.read_to_end(&mut answer))
            .await
            .unwrap();

        // Behind TLS, where a stranger's pairing is read.
        let stream = TcpStream::connect(desktop.at).await.unwrap();
        let config = sender(new_key(), Arc::new(Anybody), For::Pairing);
        if let Ok(mut stream) = call(config, stream).await {
            let mut bytes: Vec<u8> = (0..dice.below(300)).map(|_| dice.byte()).collect();
            // Often enough a yes, so that what comes after it is read too.
            if bytes.len() > 34 && dice.below(2) == 0 {
                bytes[32] = 1;
                bytes[33] = 0;
            }
            let _ = stream.write_all(&bytes).await;
            let _ = stream.flush().await;
            if bytes.len() >= 32 {
                let harmed = desktop.asked().await;
                let _ = harmed.answer.send(true);
                let _ = stream.shutdown().await;
                let done = timeout(SOON, harmed.done).await.unwrap().unwrap();
                assert!(done.is_err(), "{done:?}");
                asked += 1;
            }
        }
        // And what a builder that means harm tells a laptop.
        let (theirs, ours) = tokio::io::duplex(4096);
        let bytes: Vec<u8> = (0..dice.below(300)).map(|_| dice.byte()).collect();
        let harm = async {
            let config = tls::builder(new_key(), Arc::new(Anybody), For::Pairing);
            let mut stream = tokio_rustls::TlsAcceptor::from(config).accept(ours).await?;
            stream.write_all(&bytes).await?;
            stream.shutdown().await
        };
        let at_laptop = async {
            let config = sender(laptop.clone(), Arc::new(Anybody), For::Pairing);
            Pairing::calling(call(config, theirs).await?, laptop.public(), &open_page()).await
        };
        let (at_laptop, _) = tokio::join!(at_laptop, harm);
        assert!(at_laptop.is_err());
        tries += 1;
    }
    assert_eq!(desktop.reached.load(Ordering::SeqCst), 0);
    assert_eq!(desktop.guests(), 1);
    desktop.work(&laptop).await.unwrap();
    println!("{tries} tries, {asked} of them up to the digits");
}

/// The first message of a real connection.
async fn recorded(key: &Arc<dyn Key>, whom: impl Whom + 'static) -> Vec<u8> {
    let (mut heard, theirs) = tokio::io::duplex(1 << 16);
    let config = sender(key.clone(), Arc::new(whom), For::Pairing);
    let calling = tokio::spawn(call(config, theirs));
    let mut bytes = vec![0; 1 << 14];
    let length = heard.read(&mut bytes).await.unwrap();
    calling.abort();
    bytes.truncate(length);
    bytes
}

/// Random enough, and the same again with the number that it prints.
struct Dice(u64);

impl Dice {
    fn new() -> Self {
        let seed = std::env::var("HIDECORE_HARM_SEED").ok();
        let seed = seed.map(|seed| seed.parse().unwrap()).unwrap_or_else(|| {
            let now = std::time::SystemTime::now();
            let since = now.duration_since(std::time::UNIX_EPOCH).unwrap();
            since.as_nanos() as u64 | 1
        });
        println!("HIDECORE_HARM_SEED={seed}");
        Self(seed)
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 32) as u8
    }

    fn below(&mut self, most: usize) -> usize {
        (self.next() >> 16) as usize % most.max(1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}
