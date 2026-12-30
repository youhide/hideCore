//! The socket for the app and the command line ([`hidecore_core::peers`]). It is not where the
//! control socket is: what pairs and removes must be out of every container's reach.

use std::io;
use std::sync::Arc;

use hidecore_core::peers::{PeerReply, PeerRequest, Side};
use hidecore_core::protocol::{FrameDecoder, FrameError, PROTOCOL_VERSION, encode};
use hidecore_platform::ipc::{Listener, Stream};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{MissedTickBehavior, interval};

use super::{Peers, on_others, page};
use crate::engine::Backend;

/// A client, with what came of its frames.
pub struct Client {
    stream: Stream,
    decoder: FrameDecoder,
}

impl Client {
    pub fn new(stream: Stream) -> Self {
        Self {
            stream,
            decoder: FrameDecoder::new(),
        }
    }

    /// What it says next, `None` once it left. A message that is not known is answered and
    /// passed over. May be given up in the middle and asked again.
    pub async fn next<M: DeserializeOwned>(&mut self) -> io::Result<Option<M>> {
        let mut buffer = [0; 4096];
        loop {
            match self.decoder.next_message::<M>() {
                Ok(Some(message)) => return Ok(Some(message)),
                Ok(None) => {}
                // From a client of another version, which goes on without what it asked for.
                Err(FrameError::Json(_)) => {
                    self.error("this hideCore does not know what it was asked")
                        .await?;
                    continue;
                }
                Err(error) => return Err(io::Error::other(error)),
            }
            let read = self.stream.read(&mut buffer).await?;
            if read == 0 {
                return Ok(None);
            }
            self.decoder.push(&buffer[..read]);
        }
    }

    pub async fn send(&mut self, reply: &PeerReply) -> io::Result<()> {
        let frame = encode(reply).map_err(io::Error::other)?;
        self.stream.write_all(&frame).await
    }

    pub async fn error(&mut self, message: impl Into<String>) -> io::Result<()> {
        let message = message.into();
        self.send(&PeerReply::Error { message }).await
    }

    async fn result(&mut self, outcome: io::Result<()>) -> io::Result<()> {
        match outcome {
            Ok(()) => self.send(&PeerReply::Done).await,
            Err(error) => self.error(error.to_string()).await,
        }
    }

    /// Waits until it leaves. It has nothing more to say.
    async fn gone(&mut self) {
        let mut more = [0];
        while matches!(self.stream.read(&mut more).await, Ok(1..)) {}
    }
}

pub async fn serve<B: Backend>(mut listener: Listener, peers: Arc<Peers<B>>) {
    loop {
        match listener.accept().await {
            Ok(stream) => {
                let peers = peers.clone();
                tokio::spawn(async move {
                    if let Err(error) = session(Client::new(stream), &peers).await {
                        log!("computers: a connection: {error}");
                    }
                });
            }
            Err(error) => {
                log!("computers: the socket: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

pub(super) async fn session<B: Backend>(
    mut client: Client,
    peers: &Arc<Peers<B>>,
) -> io::Result<()> {
    let mut greeted = false;
    while let Some(request) = client.next::<PeerRequest>().await? {
        match request {
            PeerRequest::Hello { version, .. } if version == PROTOCOL_VERSION => {
                greeted = true;
                let server = format!("hidecored {}", env!("CARGO_PKG_VERSION"));
                let version = PROTOCOL_VERSION;
                client.send(&PeerReply::Hello { version, server }).await?;
            }
            PeerRequest::Hello { version, .. } => {
                let message =
                    format!("this client speaks protocol {version}, the daemon {PROTOCOL_VERSION}");
                client.error(message).await?;
            }
            _ if !greeted => client.error("say hello first").await?,
            PeerRequest::Watch => return watch(client, peers).await,
            PeerRequest::Look => {
                if let Err(error) = peers.look_at_builders().await {
                    log!("computers: the builders: {error}");
                }
                let now = peers.now().borrow().clone();
                client.send(&PeerReply::Now { now }).await?;
            }
            PeerRequest::TurnOn { side } => turn_on(&mut client, peers, side).await?,
            PeerRequest::TurnOff { side } => {
                let off = peers.turn_off(side).await;
                client.result(off).await?;
            }
            PeerRequest::Pair { side } => return page::pair(peers, &mut client, side).await,
            PeerRequest::Remove { id } => {
                let removed = peers.remove(id).await;
                client.result(removed).await?;
            }
            PeerRequest::PrivateNetworks { id, reach } => {
                let given = peers.private_networks(id, reach).await;
                client.result(given).await?;
            }
            PeerRequest::Empty { id } => {
                let emptied = peers.empty(id).await;
                client.result(emptied).await?;
            }
            PeerRequest::NewKey => {
                let renewed = peers.new_key().await;
                client.result(renewed).await?;
            }
            PeerRequest::Address { .. } | PeerRequest::BuildsGo { .. } => {
                client.error(on_others::NOT_YET).await?;
            }
        }
    }
    Ok(())
}

/// Turns one on, and says how it goes. One that leaves gives it up.
async fn turn_on<B: Backend>(
    client: &mut Client,
    peers: &Arc<Peers<B>>,
    side: Side,
) -> io::Result<()> {
    if side == Side::OnOthers {
        let on = peers.turn_on_on_others().await;
        return client.result(on).await;
    }
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let on = peers.turn_on_for_others(move |progress| {
        let _ = tell.send(progress);
    });
    tokio::pin!(on);
    let mut more = [0];
    let outcome = loop {
        tokio::select! {
            biased;
            Some(progress) = told.recv() => {
                client.send(&PeerReply::Progress { progress }).await?;
            }
            outcome = &mut on => break outcome,
            read = client.stream.read(&mut more) => {
                if !matches!(read, Ok(1..)) {
                    return Ok(());
                }
            }
        }
    };
    // What it said in the same breath as it ended.
    while let Ok(progress) = told.try_recv() {
        client.send(&PeerReply::Progress { progress }).await?;
    }
    client.result(outcome).await
}

/// How it all is, now and at each change, until the client leaves.
async fn watch<B: Backend>(mut client: Client, peers: &Arc<Peers<B>>) -> io::Result<()> {
    let mut now = peers.now();
    let mut sizes = interval(peers.system.times.sizes);
    sizes.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut told = true;
    loop {
        if std::mem::take(&mut told) {
            let now = now.borrow_and_update().clone();
            client.send(&PeerReply::Now { now }).await?;
        }
        tokio::select! {
            changed = now.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                told = true;
            }
            // At once, and then now and then.
            _ = sizes.tick() => {
                if let Err(error) = peers.look_at_builders().await {
                    log!("computers: the builders: {error}");
                }
            }
            () = client.gone() => return Ok(()),
        }
    }
}
