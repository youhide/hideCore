//! Stands between a client and a service of gRPC's, and lets through what is on a list (ADR 0045, 5).
//! All else is answered here, and the service never hears of it: also what a later version of
//! it adds.
//!
//! Both sides speak HTTP/2 with the gate and not with each other. So nothing of the one
//! connection's own, as its settings, its compressed headers and its odd frames, reaches the other.

use std::future::poll_fn;
use std::io;
use std::sync::Arc;

use h2::server::SendResponse;
use h2::{RecvStream, SendStream, client, server};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response};
use prost::bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;

use crate::WINDOW;

/// What is done with a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// It passes, and this comes before the first message of the answer: a whole message, as
    /// [`crate::message`] makes them.
    PassAfter(Bytes),
    /// The caller is told this, as of a call that the service does not have.
    Refuse(&'static str),
}

/// So many calls at once on one connection. A build has a handful, and one more for each part
/// of it that runs beside the others.
const CALLS: u32 = 256;

/// The most that the names and values before a call may have together.
const HEADERS: u32 = 64 << 10;

/// `UNIMPLEMENTED`: clients know how to go on without a call that a service does not have.
const NOT_ALLOWED: i32 = 12;
/// `UNAVAILABLE`.
const NOT_THERE: i32 = 14;

/// Who decides, and speaks for the service where it cannot.
pub trait Keeper: Send + Sync + 'static {
    /// What is done with a call, by its path: `/package.Service/Method`.
    fn judge(&self, path: &str) -> Verdict;

    /// Why the service is not there any more, for the calls that it leaves without an answer.
    fn gone(&self) -> String {
        "the service ended".to_owned()
    }
}

/// Passes calls from `caller` to `service`, as `keeper` says. Ends when the caller has gone, with
/// all that it had begun. The other way round, a service that ends takes the caller's
/// connection with it, once each call was told.
pub async fn pass<Caller, Service>(
    caller: Caller,
    service: Service,
    keeper: impl Keeper,
) -> io::Result<()>
where
    Caller: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    Service: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut caller = server::Builder::new()
        .initial_window_size(WINDOW)
        .initial_connection_window_size(WINDOW)
        .max_concurrent_streams(CALLS)
        .max_header_list_size(HEADERS)
        .handshake::<_, Bytes>(caller)
        .await
        .map_err(io::Error::other)?;
    let (service, connection) = client::Builder::new()
        .initial_window_size(WINDOW)
        .initial_connection_window_size(WINDOW)
        .max_header_list_size(HEADERS)
        .enable_push(false)
        .handshake::<_, Bytes>(service)
        .await
        .map_err(io::Error::other)?;
    let mut connection = std::pin::pin!(connection);
    let keeper = Arc::new(keeper);
    let mut calls = JoinSet::new();
    loop {
        tokio::select! {
            came = caller.accept() => {
                let Some(came) = came else { return Ok(()) };
                let (request, answer) = came.map_err(io::Error::other)?;
                calls.spawn(call(request, answer, service.clone(), keeper.clone()));
            }
            ended = &mut connection => {
                // What it said last is still on its way to the caller.
                caller.graceful_shutdown();
                let _ = poll_fn(|context| caller.poll_closed(context)).await;
                return ended.map_err(io::Error::other);
            }
            Some(_) = calls.join_next() => {}
        }
    }
}

/// One call. What goes wrong ends it on both sides, and nothing else.
async fn call(
    request: Request<RecvStream>,
    mut answer: SendResponse<Bytes>,
    service: client::SendRequest<Bytes>,
    keeper: Arc<impl Keeper>,
) {
    let verdict = match request.uri().query() {
        // gRPC has none. By its path alone it would not be what was looked at.
        Some(_) => Verdict::Refuse("this is not a call"),
        None if request.method() != Method::POST => Verdict::Refuse("this is not a call"),
        None => keeper.judge(request.uri().path()),
    };
    let first = match verdict {
        Verdict::Pass => None,
        Verdict::PassAfter(first) => Some(first),
        Verdict::Refuse(why) => return refuse(&mut answer, NOT_ALLOWED, why),
    };
    let (head, body) = request.into_parts();
    let mut service = match service.ready().await {
        Ok(service) => service,
        Err(_) => return refuse(&mut answer, NOT_THERE, &keeper.gone()),
    };
    let mut onward = Request::post(format!("http://localhost{}", head.uri.path()));
    if let Some(headers) = onward.headers_mut() {
        *headers = plain(head.headers);
    }
    let Ok(onward) = onward.body(()) else {
        return refuse(&mut answer, NOT_ALLOWED, "this is not a call");
    };
    let Ok((answered, mut to_service)) = service.send_request(onward, body.is_end_stream()) else {
        return refuse(&mut answer, NOT_THERE, &keeper.gone());
    };
    let there = async {
        if body.is_end_stream() {
            return Ok(());
        }
        carry(body, &mut to_service, None).await
    };
    let back = async {
        let (head, body) = match answered.await {
            Ok(answered) => answered.into_parts(),
            Err(error) if error.is_reset() => return Err(error),
            Err(_) => {
                refuse(&mut answer, NOT_THERE, &keeper.gone());
                return Ok(());
            }
        };
        let mut onward = Response::new(());
        *onward.status_mut() = head.status;
        *onward.headers_mut() = plain(head.headers);
        let ended = body.is_end_stream();
        let mut to_caller = answer.send_response(onward, ended)?;
        if !ended {
            match carry(body, &mut to_caller, first).await {
                Err((Side::From, error)) if !error.is_reset() => {
                    to_caller.send_trailers(failure(NOT_THERE, &keeper.gone()))?;
                }
                carried => carried.map_err(|(_, error)| error)?,
            }
        }
        Ok::<_, h2::Error>(())
    };
    // An answer may be whole before all of the question was sent, and is the end of the call.
    let ended = async {
        let mut back = std::pin::pin!(back);
        tokio::select! {
            ended = &mut back => ended,
            sent = there => match sent {
                Err((Side::From, error)) => Err(error),
                // Its answer says why it takes no more.
                Ok(()) | Err((Side::To, _)) => back.await,
            },
        }
    };
    let ended = ended.await;
    // Dropped, both streams are reset if they are not at their end.
    if let Err(error) = ended {
        answer.send_reset(error.reason().unwrap_or(h2::Reason::CANCEL));
    }
}

/// Which end of a [`carry`] broke.
#[derive(Clone, Copy)]
enum Side {
    From,
    To,
}

/// Passes a body on, with what comes after it. No more is taken in than goes out.
async fn carry(
    mut from: RecvStream,
    to: &mut SendStream<Bytes>,
    first: Option<Bytes>,
) -> Result<(), (Side, h2::Error)> {
    let of_from = |error| (Side::From, error);
    let of_to = |error| (Side::To, error);
    if let Some(first) = first {
        give(to, first).await.map_err(of_to)?;
    }
    loop {
        // Who does not want it any more says so while nothing comes.
        let data = tokio::select! {
            data = from.data() => data,
            reset = poll_fn(|context| to.poll_reset(context)) => {
                return Err(of_to(reset.map_or_else(|error| error, Into::into)));
            }
        };
        let Some(data) = data else { break };
        let data = data.map_err(of_from)?;
        let length = data.len();
        give(to, data).await.map_err(of_to)?;
        let released = from.flow_control().release_capacity(length);
        released.map_err(of_from)?;
    }
    let ended = match from.trailers().await.map_err(of_from)? {
        Some(trailers) => to.send_trailers(plain(trailers)),
        None => to.send_data(Bytes::new(), true),
    };
    ended.map_err(of_to)
}

async fn give(to: &mut SendStream<Bytes>, mut data: Bytes) -> Result<(), h2::Error> {
    while !data.is_empty() {
        to.reserve_capacity(data.len());
        let room = poll_fn(|context| to.poll_capacity(context)).await;
        let room = room.ok_or(h2::Reason::CANCEL)??;
        let part = data.split_to(room.min(data.len()));
        if !part.is_empty() {
            to.send_data(part, false)?;
        }
    }
    Ok(())
}

/// Without what is one connection's own, which HTTP/2 does not even allow.
fn plain(mut headers: HeaderMap) -> HeaderMap {
    const OWN: [HeaderName; 7] = [
        http::header::CONNECTION,
        http::header::HOST,
        http::header::TRANSFER_ENCODING,
        http::header::UPGRADE,
        http::header::PROXY_AUTHENTICATE,
        http::header::PROXY_AUTHORIZATION,
        http::header::CONTENT_LENGTH,
    ];
    for name in OWN {
        headers.remove(name);
    }
    headers
}

/// How gRPC says that a call failed.
fn failure(status: i32, why: &str) -> HeaderMap {
    // Percent signs and what is not a letter of ASCII's are written by their numbers.
    let mut words = String::new();
    for byte in why.bytes() {
        match byte {
            b' '..=b'~' if byte != b'%' => words.push(char::from(byte)),
            _ => words += &format!("%{byte:02X}"),
        }
    }
    let mut failure = HeaderMap::new();
    failure.insert("grpc-status", status.into());
    let words = HeaderValue::try_from(words).expect("only letters of ASCII's");
    failure.insert("grpc-message", words);
    failure
}

/// The whole answer in its headers, as gRPC has it for a failure.
fn refuse(answer: &mut SendResponse<Bytes>, status: i32, why: &str) {
    let mut refused = Response::new(());
    *refused.headers_mut() = failure(status, why);
    let kind = HeaderValue::from_static("application/grpc");
    refused
        .headers_mut()
        .insert(http::header::CONTENT_TYPE, kind);
    // The caller may be gone already.
    let _ = answer.send_response(refused, true);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::duplex;
    use tokio::time::timeout;

    use super::*;

    const SOON: Duration = Duration::from_secs(5);

    struct List;

    impl Keeper for List {
        fn judge(&self, path: &str) -> Verdict {
            match path {
                "/a.Service/Say" | "/a.Service/Leaves" => Verdict::Pass,
                "/a.Service/Status" => Verdict::PassAfter(Bytes::from_static(b"first ")),
                _ => Verdict::Refuse("not on the list"),
            }
        }

        fn gone(&self) -> String {
            "100% full\n".to_owned()
        }
    }

    /// A service that says back what it hears, with the path and one header of the call after it. It
    /// keeps a list of the calls that came.
    async fn service(
        io: tokio::io::DuplexStream,
        came: tokio::sync::mpsc::UnboundedSender<String>,
    ) {
        let mut connection = server::handshake(io).await.unwrap();
        while let Some(call) = connection.accept().await {
            let Ok((request, mut answer)) = call else {
                return;
            };
            let path = request.uri().path().to_owned();
            came.send(path.clone()).unwrap();
            assert!(request.headers().get("host").is_none());
            let id = request.headers().get("build-id").cloned();
            tokio::spawn(async move {
                let mut to = answer.send_response(Response::new(()), false).unwrap();
                if path.ends_with("Leaves") {
                    return to.send_reset(h2::Reason::INTERNAL_ERROR);
                }
                let mut body = request.into_body();
                while let Some(data) = body.data().await {
                    let Ok(data) = data else { return };
                    let length = data.len();
                    give(&mut to, data).await.unwrap();
                    body.flow_control().release_capacity(length).unwrap();
                }
                let mut trailers = HeaderMap::new();
                trailers.insert("grpc-status", 0.into());
                if let Some(id) = id {
                    trailers.insert("build-id", id);
                }
                to.send_trailers(trailers).unwrap();
            });
        }
    }

    struct Through {
        requests: client::SendRequest<Bytes>,
        came: tokio::sync::mpsc::UnboundedReceiver<String>,
        gate: tokio::task::JoinHandle<io::Result<()>>,
        service: tokio::task::JoinHandle<()>,
        connection: tokio::task::JoinHandle<Result<(), h2::Error>>,
    }

    async fn through() -> Through {
        let ((ours, a), (b, theirs)) = (duplex(1 << 16), duplex(1 << 16));
        let (tell, came) = tokio::sync::mpsc::unbounded_channel();
        let service = tokio::spawn(service(theirs, tell));
        let gate = tokio::spawn(pass(a, b, List));
        let (requests, connection) = client::handshake(ours).await.unwrap();
        Through {
            requests: requests.ready().await.unwrap(),
            came,
            gate,
            service,
            connection: tokio::spawn(connection),
        }
    }

    impl Through {
        async fn call(
            &mut self,
            request: Request<()>,
            data: Bytes,
        ) -> Result<(HeaderMap, Vec<u8>, HeaderMap), h2::Error> {
            let (answer, mut to) = self.requests.send_request(request, false)?;
            let sending = tokio::spawn(async move {
                give(&mut to, data).await?;
                to.send_data(Bytes::new(), true)
            });
            let (head, mut body) = answer.await?.into_parts();
            let mut all = Vec::new();
            while let Some(data) = body.data().await {
                let data = data?;
                body.flow_control().release_capacity(data.len())?;
                all.extend_from_slice(&data);
            }
            let trailers = body.trailers().await?.unwrap_or_default();
            let _ = sending.await.unwrap();
            Ok((head.headers, all, trailers))
        }
    }

    fn request(method: Method, path: &str) -> Request<()> {
        Request::builder()
            .method(method)
            .uri(format!("http://there{path}"))
            .header("build-id", "seven")
            .body(())
            .unwrap()
    }

    #[tokio::test]
    async fn what_is_on_the_list_goes_through_whole() {
        let mut through = through().await;
        // More than any window has room for.
        let much = Bytes::from(vec![7; 5 << 20]);
        let (_, all, trailers) = through
            .call(request(Method::POST, "/a.Service/Say"), much.clone())
            .await
            .unwrap();
        assert!(all == much);
        assert_eq!(trailers["grpc-status"], "0");
        assert_eq!(trailers["build-id"], "seven");
        let said = Bytes::from_static(b"then");
        let answer = through.call(request(Method::POST, "/a.Service/Status"), said);
        assert_eq!(answer.await.unwrap().1, b"first then");
    }

    #[tokio::test]
    async fn the_service_does_not_hear_of_anything_else() {
        let mut through = through().await;
        for path in [
            "/a.Service/Prune",
            "/a.Service/say",
            "/a.Service/Say/",
            "/a.Service//Say",
            "//a.Service/Say",
            "/a.Service/%53ay",
            "/a.Service/./Say",
            "/a.Service/Say?a=b",
            "/a.Service/Say?",
            "/b.Service/Say",
            "/",
        ] {
            let (headers, all, _) = through
                .call(request(Method::POST, path), Bytes::new())
                .await
                .unwrap();
            assert_eq!(headers["grpc-status"], "12", "{path}");
            assert!(all.is_empty());
        }
        for method in [Method::GET, Method::PUT, Method::CONNECT] {
            // Some are no request at all by HTTP/2's own rules.
            if let Ok((headers, ..)) = through
                .call(request(method.clone(), "/a.Service/Say"), Bytes::new())
                .await
            {
                assert_eq!(headers["grpc-status"], "12", "{method}");
            }
        }
        assert!(through.came.try_recv().is_err());
    }

    #[tokio::test]
    async fn one_call_that_breaks_is_not_the_end_of_the_others() {
        let mut through = through().await;
        let broken = through
            .call(request(Method::POST, "/a.Service/Leaves"), Bytes::new())
            .await;
        assert_eq!(
            broken.unwrap_err().reason(),
            Some(h2::Reason::INTERNAL_ERROR)
        );
        let said = Bytes::from_static(b"still here");
        let answer = through.call(request(Method::POST, "/a.Service/Say"), said);
        assert_eq!(answer.await.unwrap().1, b"still here");
    }

    #[tokio::test]
    async fn it_ends_with_either_side() {
        let gone = through().await;
        gone.connection.abort();
        drop(gone.requests);
        let _ = timeout(SOON, gone.gate).await.unwrap().unwrap();
        timeout(SOON, gone.service).await.unwrap().unwrap();

        let gone = through().await;
        gone.service.abort();
        let _ = timeout(SOON, gone.gate).await.unwrap().unwrap();
        let _ = timeout(SOON, gone.connection).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_call_is_told_why_the_service_has_gone() {
        let mut through = through().await;
        let mut said = Vec::new();
        for path in ["/a.Service/Say", "/a.Service/Say"] {
            let call = request(Method::POST, path);
            let (answer, mut to) = through.requests.send_request(call, false).unwrap();
            give(&mut to, Bytes::from_static(b"begun")).await.unwrap();
            let mut body = answer.await.unwrap().into_body();
            assert_eq!(body.data().await.unwrap().unwrap(), "begun");
            said.push((to, body));
        }
        // With its connection, as when its process is killed.
        through.service.abort();
        for (_to, mut body) in said {
            let more = body.data().await;
            assert!(more.is_none(), "{more:?}");
            let trailers = body.trailers().await.unwrap().unwrap();
            let error = crate::outcome(&trailers).unwrap_err();
            assert_eq!(error.to_string(), "100% full\n");
        }
        let _ = timeout(SOON, through.gate).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_caller_that_stops_reading_stops_the_service_and_nothing_piles_up() {
        let mut through = through().await;
        let (answer, mut to) = through
            .requests
            .send_request(request(Method::POST, "/a.Service/Say"), false)
            .unwrap();
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = sent.clone();
        let sending = tokio::spawn(async move {
            loop {
                let piece = Bytes::from(vec![0; 1 << 16]);
                give(&mut to, piece).await.unwrap();
                count.fetch_add(1 << 16, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let _answer = answer.await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let sent = sent.load(std::sync::atomic::Ordering::SeqCst);
        // The windows on the way, and no more.
        assert!(sent <= 4 * WINDOW as usize, "{sent}");
        sending.abort();
    }
}
