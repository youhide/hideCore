//! The pairing page, as the daemon has it: one at a time, there as long as the client's
//! connection. What it is for and how often it may be tried is [`hidecore_peers`]' to say.

use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use hidecore_core::peers::{Page as Shown, PageRequest, PeerReply, Side};
use hidecore_peers::Error;
use hidecore_peers::door::Asked;
use hidecore_peers::page::{OPEN, Page};
use hidecore_peers::pairing::{About, Paired, Pairing};
use hidecore_peers::pairs::{Builder, Pairs};
use hidecore_peers::tls::{Anybody, For, call, sender};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout};

use super::socket::Client;
use super::{Peers, id, net};
use crate::engine::Backend;

/// How long a call may take to be answered.
const CALL: Duration = Duration::from_secs(5);
/// How often the page is looked at, which time and failed tries close.
const LOOK: Duration = Duration::from_millis(200);

/// Gives the page back, and closes it, however it ends.
struct Open<'a> {
    taken: &'a std::sync::atomic::AtomicBool,
    page: Page,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.page.close();
        self.taken.store(false, Ordering::SeqCst);
    }
}

/// Shows the page to `client` until it pairs, gives up or leaves.
pub(super) async fn pair<B: Backend>(
    peers: &Arc<Peers<B>>,
    client: &mut Client,
    side: Side,
) -> io::Result<()> {
    let (on, what) = {
        let state = peers.state();
        match side {
            Side::ForOthers => (state.for_others, "Build for other computers"),
            Side::OnOthers => (state.on_others, "Build on other computers"),
        }
    };
    if !on {
        return client.error(format!("Turn on \"{what}\" first.")).await;
    }
    if peers.page_open.swap(true, Ordering::SeqCst) {
        return client.error("A pairing page is open already.").await;
    }
    // Before all that may fail, so that it is given back.
    let mut open = Open {
        taken: &peers.page_open,
        page: Page::default(),
    };
    let (pairs, _) = match peers.pairs().await {
        Ok(pairs) => pairs,
        Err(error) => return client.error(error.to_string()).await,
    };
    match side {
        Side::ForOthers => {
            let door = {
                let door = peers.door.lock().await;
                door.as_ref()
                    .map(|door| (door.page.clone(), door.asked.clone()))
            };
            let Some((page, asked)) = door else {
                let trouble = peers.state().trouble.clone();
                let trouble = trouble.unwrap_or_else(|| "it does not listen yet".into());
                return client.error(trouble).await;
            };
            open.page = page;
            called(peers, client, &open.page, &asked, &pairs).await
        }
        Side::OnOthers => {
            *peers.calling.lock().unwrap_or_else(PoisonError::into_inner) = Some(open.page.clone());
            let shown = calling(peers, client, &open.page, &pairs).await;
            *peers.calling.lock().unwrap_or_else(PoisonError::into_inner) = None;
            shown
        }
    }
}

fn closed(since: Instant) -> Shown {
    let why = if since.elapsed() >= OPEN {
        "The page was open for five minutes."
    } else {
        "The page was closed: three tries came to nothing, or it was turned off."
    };
    Shown::Closed { why: why.into() }
}

async fn show(client: &mut Client, page: Shown) -> io::Result<()> {
    client.send(&PeerReply::Page { page }).await
}

fn waiting<B: Backend>(
    peers: &Peers<B>,
    side: Side,
    since: Instant,
    failed: Option<String>,
) -> Shown {
    let addresses = match side {
        Side::ForOthers => peers.state().addresses.clone(),
        Side::OnOthers => Vec::new(),
    };
    Shown::Waiting {
        seconds: OPEN.saturating_sub(since.elapsed()).as_secs(),
        name: peers.system.name.clone(),
        addresses,
        failed,
    }
}

/// The page of the one that is called.
async fn called<B: Backend>(
    peers: &Arc<Peers<B>>,
    client: &mut Client,
    page: &Page,
    asked: &Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Asked>>>,
    pairs: &Arc<Pairs>,
) -> io::Result<()> {
    let mut asked = asked.lock().await;
    // Nobody who asked before this page was there.
    while asked.try_recv().is_ok() {}
    page.open();
    let since = Instant::now();
    let mut failed = None;
    loop {
        if !page.is_open() {
            return show(client, closed(since)).await;
        }
        show(
            client,
            waiting(peers, Side::ForOthers, since, failed.take()),
        )
        .await?;
        let next = loop {
            tokio::select! {
                next = asked.recv() => break next,
                message = client.next::<PageRequest>() => {
                    if message?.is_none() {
                        return Ok(());
                    }
                }
                () = sleep(LOOK) => {
                    if !page.is_open() {
                        break None;
                    }
                }
            }
        };
        let Some(next) = next else {
            return show(client, closed(since)).await;
        };
        let digits = next.digits.to_string().replace(' ', "");
        show(
            client,
            Shown::Digits {
                digits: digits.clone(),
            },
        )
        .await?;
        let mut answer = Some(next.answer);
        let mut done = next.done;
        let done = loop {
            tokio::select! {
                done = &mut done => break done,
                message = client.next::<PageRequest>() => match message? {
                    // Dropped, the answer is a no.
                    None => return Ok(()),
                    Some(PageRequest::Answer { same }) => {
                        answer_with(&mut answer, same);
                        if same {
                            let digits = digits.clone();
                            show(client, Shown::WaitingForTheOther { digits }).await?;
                        }
                    }
                    Some(PageRequest::Call { .. }) => {}
                },
            }
        };
        match done.unwrap_or(Err(Error::NotNow)) {
            Ok(guest) => {
                peers.reread(pairs).await;
                let paired = Shown::Paired {
                    id: id(&guest.key),
                    name: guest.name,
                };
                return show(client, paired).await;
            }
            Err(error) => failed = Some(error.to_string()),
        }
    }
}

fn answer_with(answer: &mut Option<oneshot::Sender<bool>>, same: bool) {
    if let Some(answer) = answer.take() {
        let _ = answer.send(same);
    }
}

/// The page of the one that calls.
async fn calling<B: Backend>(
    peers: &Arc<Peers<B>>,
    client: &mut Client,
    page: &Page,
    pairs: &Arc<Pairs>,
) -> io::Result<()> {
    page.open();
    let since = Instant::now();
    let mut failed = None;
    loop {
        if !page.is_open() {
            return show(client, closed(since)).await;
        }
        show(client, waiting(peers, Side::OnOthers, since, failed.take())).await?;
        let address = loop {
            tokio::select! {
                message = client.next::<PageRequest>() => match message? {
                    None => return Ok(()),
                    Some(PageRequest::Call { address }) => break Some(address),
                    Some(PageRequest::Answer { .. }) => {}
                },
                () = sleep(LOOK) => {
                    if !page.is_open() {
                        break None;
                    }
                }
            }
        };
        let Some(address) = address else {
            return show(client, closed(since)).await;
        };
        let (host, port) = match net::parse(&address) {
            Ok(parsed) => parsed,
            Err(error) => {
                failed = Some(error.to_string());
                continue;
            }
        };
        show(
            client,
            Shown::Calling {
                address: address.clone(),
            },
        )
        .await?;
        let (answer, answered) = oneshot::channel();
        let (tell, mut told) = oneshot::channel();
        let attempt = attempt(peers, pairs, page, (host, port), answered, tell);
        tokio::pin!(attempt);
        let mut answer = Some(answer);
        let mut digits = String::new();
        let kept = loop {
            tokio::select! {
                kept = &mut attempt => break kept,
                shown = &mut told, if digits.is_empty() => {
                    if let Ok(shown) = shown {
                        digits = shown;
                        let digits = digits.clone();
                        show(client, Shown::Digits { digits }).await?;
                    }
                }
                message = client.next::<PageRequest>() => match message? {
                    None => return Ok(()),
                    Some(PageRequest::Answer { same }) if !digits.is_empty() => {
                        answer_with(&mut answer, same);
                        if same {
                            let digits = digits.clone();
                            show(client, Shown::WaitingForTheOther { digits }).await?;
                        }
                    }
                    Some(_) => {}
                },
            }
        };
        match kept {
            Ok(builder) => {
                peers.reread(pairs).await;
                let paired = Shown::Paired {
                    id: id(&builder.key),
                    name: builder.name,
                };
                return show(client, paired).await;
            }
            Err(error) => failed = Some(error),
        }
    }
}

/// One try to pair with the computer at `place`. `tell` hears the digits, and `answered` says
/// what the user says of them.
async fn attempt<B: Backend>(
    peers: &Arc<Peers<B>>,
    pairs: &Arc<Pairs>,
    page: &Page,
    place: (String, u16),
    answered: oneshot::Receiver<bool>,
    tell: oneshot::Sender<String>,
) -> Result<Builder, String> {
    let (host, port) = place;
    let nobody = |error: io::Error| format!("Nobody answers at {host}, port {port}: {error}");
    let connect = TcpStream::connect((host.as_str(), port));
    let stream = timeout(CALL, connect)
        .await
        .map_err(|_| nobody(io::ErrorKind::TimedOut.into()))?
        .map_err(nobody)?;
    let key = pairs.key();
    let config = sender(key.clone(), Arc::new(Anybody), For::Pairing);
    let stream = call(config, stream).await.map_err(|error| {
        format!("{host} did not take the call. Is its pairing page open? ({error})")
    })?;
    let pairing = Pairing::calling(stream, key.public(), page)
        .await
        .map_err(|error| error.to_string())?;
    let _ = tell.send(pairing.digits().to_string().replace(' ', ""));
    let about = About {
        name: peers.system.name.clone(),
        at: Vec::new(),
    };
    let typed = written(&host, port);
    let keeping = pairs.clone();
    let keep = |paired: Paired| {
        let others = paired.about.at.into_iter().filter(|other| *other != typed);
        let mut at = vec![typed.clone()];
        at.extend(others);
        let builder = Builder {
            key: paired.key,
            name: paired.about.name,
            at,
        };
        // The keeper and the disk are slow.
        tokio::task::block_in_place(|| keeping.add_builder(builder.clone()))?;
        Ok(builder)
    };
    let ours = async { answered.await.unwrap_or(false) };
    let kept = pairing.decide(ours, &about, keep).await;
    kept.map_err(|error| error.to_string())
}

/// A place as it is kept: the port only if it is not the usual one, and IPv6 in brackets with it.
fn written(host: &str, port: u16) -> String {
    match port {
        hidecore_core::peers::PORT => host.into(),
        port if host.contains(':') => format!("[{host}]:{port}"),
        port => format!("{host}:{port}"),
    }
}
