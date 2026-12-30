use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use hidecore_core::config::{FreezePolicy, IdleConfig};
use hidecore_core::guest::Protocol;
use hidecore_core::kubernetes::PortHere;
use hidecore_core::protocol::FrameDecoder;
use hidecore_platform::ipc;
use hyper::body::{Body, Frame};
use hyper::service::service_fn;
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::server::WebPkiClientVerifier;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio_rustls::TlsAcceptor;

use super::*;
use crate::engine::tests::FakeBackend;

type World = Arc<Engine<Arc<FakeBackend>>>;

/// A client of the feed.
struct Client {
    stream: Stream,
    decoder: FrameDecoder,
}

impl Client {
    fn new(engine: &World, cluster: &Arc<Cluster>) -> Self {
        let (stream, server) = ipc::pair().unwrap();
        let (engine, cluster) = (engine.clone(), cluster.clone());
        tokio::spawn(async move { watch(server, &engine, &cluster).await });
        Self {
            stream,
            decoder: FrameDecoder::new(),
        }
    }

    /// What it hears once that is as `wanted`.
    async fn until(&mut self, wanted: impl Fn(&Contents) -> bool) -> Contents {
        let mut last = None;
        let heard = async {
            let mut buffer = [0; 4096];
            loop {
                while let Some(message) = self.decoder.next_message().unwrap() {
                    let ServerMessage::Cluster(contents) = message else {
                        panic!("{message:?}");
                    };
                    if wanted(&contents) {
                        return contents;
                    }
                    last = Some(contents);
                }
                let read = self.stream.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0, "closed");
                self.decoder.push(&buffer[..read]);
            }
        };
        let heard = tokio::time::timeout(Duration::from_secs(120), heard).await;
        heard.unwrap_or_else(|_| panic!("{last:?}"))
    }
}

/// An engine that runs, with a cluster that is on.
async fn world(api: SocketAddr, credentials: Credentials) -> World {
    let backend = Arc::new(FakeBackend::default());
    *backend.cluster.0.lock().unwrap() = Some((api, credentials));
    let engine = Engine::new(backend);
    engine.machine().await.unwrap();
    engine.note_kubernetes(|now| now.cluster.state = State::On);
    engine
}

fn row(state: &str, object: &Value) -> Value {
    json!({ "cells": ["name", state], "object": object })
}

fn a_pod(name: &str, id: &str) -> Value {
    json!({
        "metadata": {
            "uid": id, "name": name, "namespace": "default",
            "creationTimestamp": "2026-12-25T00:00:10Z",
        },
        "spec": { "containers": [{ "name": "app", "image": "app" }] },
        "status": { "phase": "Running", "containerStatuses": [{
            "name": "app", "image": "app:latest", "ready": true, "restartCount": 2,
            "containerID": "docker://0123abcdef", "state": { "running": {} },
        }] },
    })
}

async fn freeze(engine: &World) {
    engine.note_containers(1, crate::files::Mounts::default());
    let idle = IdleConfig {
        freeze: FreezePolicy::NoTraffic,
        after: Duration::from_millis(1),
    };
    let watching = tokio::spawn(engine.clone().watch_idle(idle));
    let mut state = engine.state();
    let frozen = state.wait_for(|state| *state == EngineState::Frozen).await;
    drop(frozen.unwrap());
    watching.abort();
}

fn a_load_balancer() -> Value {
    json!({
        "metadata": { "uid": "9", "name": "web", "namespace": "default" },
        "spec": { "type": "LoadBalancer", "ports": [
            { "port": 8080, "protocol": "TCP", "nodePort": 30080 },
        ] },
        "status": { "loadBalancer": {} },
    })
}

/// Says what the API of a cluster says, over TLS, to who shows the right certificate.
struct FakeApi {
    engine: World,
    /// What is told to who watches the pods.
    news: broadcast::Sender<String>,
    /// What was asked for, but for the lists.
    asked: mpsc::UnboundedReceiver<String>,
}

impl FakeApi {
    async fn new() -> Self {
        let mut authority = rcgen::CertificateParams::new(Vec::new()).unwrap();
        authority.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = rcgen::KeyPair::generate().unwrap();
        let root = authority.self_signed(&key).unwrap();
        let issuer = rcgen::Issuer::new(authority, key);
        let issue = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
            let key = rcgen::KeyPair::generate().unwrap();
            let params = rcgen::CertificateParams::new(names).unwrap();
            (params.signed_by(&key, &issuer).unwrap(), key)
        };
        let (certificate, key) = issue(&["127.0.0.1"]);
        let (ours, our_key) = issue(&["ours"]);
        let mut roots = RootCertStore::empty();
        roots.add(root.der().clone()).unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .build()
                .unwrap();
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![certificate.der().clone()],
                PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).unwrap(),
            )
            .unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let api = listener.local_addr().unwrap();
        let news = broadcast::channel(16).0;
        let (ask, asked) = mpsc::unbounded_channel();
        tokio::spawn(serve(
            listener,
            TlsAcceptor::from(Arc::new(config)),
            news.clone(),
            ask,
        ));
        let base64 = |pem: String| BASE64_STANDARD.encode(pem);
        let credentials = Credentials {
            authority: base64(root.pem()),
            certificate: base64(ours.pem()),
            key: base64(our_key.serialize_pem()),
        };
        Self {
            engine: world(api, credentials).await,
            news,
            asked,
        }
    }
}

async fn serve(
    listener: TcpListener,
    tls: TlsAcceptor,
    news: broadcast::Sender<String>,
    ask: mpsc::UnboundedSender<String>,
) {
    loop {
        let (client, _) = listener.accept().await.unwrap();
        let (tls, news, ask) = (tls.clone(), news.clone(), ask.clone());
        tokio::spawn(async move {
            let client = tls.accept(client).await.unwrap();
            let answer = service_fn(|request: Request<Incoming>| {
                let (news, ask) = (news.clone(), ask.clone());
                async move { Ok::<_, Infallible>(respond(request, &news, &ask).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(client), answer)
                .await;
        });
    }
}

type Says = http_body_util::combinators::UnsyncBoxBody<Bytes, Infallible>;

async fn respond(
    request: Request<Incoming>,
    news: &broadcast::Sender<String>,
    ask: &mpsc::UnboundedSender<String>,
) -> Response<Says> {
    let (path, query) = (
        request.uri().path().to_owned(),
        request.uri().query().unwrap_or_default().to_owned(),
    );
    let of_pods = path == "/api/v1/pods";
    if request.method() == Method::DELETE {
        let body = request.into_body().collect().await.unwrap().to_bytes();
        ask.send(format!("{path} {}", String::from_utf8_lossy(&body)))
            .unwrap();
        let status = if path.ends_with("/other") { 409 } else { 403 };
        let said = json!({ "message": "you \u{1b}[2J may not" }).to_string();
        return Response::builder()
            .status(status)
            .body(Full::from(said).boxed_unsync())
            .unwrap();
    }
    if request.method() == Method::PATCH {
        assert_eq!(
            request.headers()[header::CONTENT_TYPE],
            "application/merge-patch+json"
        );
        let body = request.into_body().collect().await.unwrap().to_bytes();
        ask.send(format!("{path} {}", String::from_utf8_lossy(&body)))
            .unwrap();
        return Response::new(Full::from("{}").boxed_unsync());
    }
    if !query.contains("watch=1") {
        assert_eq!(request.headers()[header::ACCEPT], AS_TABLE);
        let rows = if of_pods {
            vec![row("Running", &a_pod("one", "1"))]
        } else {
            vec![row("", &a_load_balancer())]
        };
        let list = json!({
            "metadata": { "resourceVersion": "7" },
            "columnDefinitions": [{ "name": "Name" }, { "name": "Status" }],
            "rows": rows,
        });
        return Response::new(Full::from(list.to_string()).boxed_unsync());
    }
    assert!(query.contains("resourceVersion=7"), "{query}");
    ask.send(format!("watch {path}")).unwrap();
    let mut heard = news.subscribe();
    let (send, receive) = mpsc::channel::<String>(1);
    tokio::spawn(async move {
        while let Ok(said) = heard.recv().await {
            if said.is_empty() || (of_pods && send.send(said).await.is_err()) {
                return;
            }
        }
    });
    Response::new(BodyExt::boxed_unsync(News(receive)))
}

/// An answer that goes on for as long as there is news.
struct News(mpsc::Receiver<String>);

impl Body for News {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let said = self.0.poll_recv(context);
        said.map(|said| said.map(|said| Ok(Frame::data(Bytes::from(said)))))
    }
}

fn event(what: &str, state: &str, object: &Value) -> String {
    let table = json!({ "rows": [row(state, object)] });
    format!("{}\n", json!({ "type": what, "object": table }))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feed_goes_with_the_cluster() {
    let mut api = FakeApi::new().await;
    let cluster = Arc::new(Cluster::default());
    let mut one = Client::new(&api.engine, &cluster);
    let first = one.until(|now| now.known).await;
    assert_eq!(first.pods.len(), 1);
    let pod = &first.pods[0];
    assert_eq!((&*pod.name, &*pod.state), ("one", "Running"));
    assert_eq!((pod.level, pod.restarts), (Level::Running, 2));
    assert_eq!(pod.containers[0].id.as_deref(), Some("0123abcdef"));

    // Another client asks nothing anew, and both hear the same.
    let mut two = Client::new(&api.engine, &cluster);
    two.until(|now| *now == first).await;
    let mut watched = vec![api.asked.recv().await, api.asked.recv().await];
    watched.sort();
    let paths = ["watch /api/v1/pods", "watch /api/v1/services"];
    assert_eq!(watched, paths.map(|path| Some(path.to_owned())));
    let added = event("ADDED", "Pending", &a_pod("a-second", "2"));
    // In pieces, as they come.
    let (begin, end) = added.split_at(40);
    api.news.send(begin.to_owned()).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    api.news.send(end.to_owned()).unwrap();
    for client in [&mut one, &mut two] {
        let now = client.until(|now| now.pods.len() == 2).await;
        assert_eq!(now.pods[0].name, "a-second");
        assert_eq!(now.pods[0].state, "Pending");
    }
    let gone = event("DELETED", "Terminating", &a_pod("one", "1"));
    api.news.send(gone).unwrap();
    one.until(|now| now.pods.len() == 1 && now.pods[0].id == "2")
        .await;

    // What it no longer knows is asked for from the beginning.
    let forgot = json!({ "type": "ERROR", "object": { "code": 410 } });
    api.news.send(format!("{forgot}\n")).unwrap();
    one.until(|now| now.pods.len() == 1 && now.pods[0].id == "1")
        .await;

    // Off, it says so, and is there again without being asked.
    let turn = |state: State| {
        api.engine
            .note_kubernetes(|now| now.cluster.state = state.clone());
    };
    turn(State::Off);
    assert_eq!(one.until(|now| !now.known).await, Contents::default());
    turn(State::On);
    one.until(|now| now.known).await;

    // It asks nothing once the last one left.
    drop((one, two));
    while cluster.asking.lock().unwrap().task.is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*cluster.contents.borrow(), Contents::default());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_load_balancer_is_told_its_address() {
    let mut api = FakeApi::new().await;
    let cluster = Arc::new(Cluster::default());
    let mut ways = cluster.ways();
    tokio::spawn(ways::keep(api.engine.clone(), cluster.clone()));
    let ways = ways.wait_for(|ways| !ways.is_empty()).await.unwrap();
    let port = ways[0].port.clone();
    assert_eq!((port.here, ways[0].node), (8080, Some(30080)));
    drop(ways);
    // Nobody looks, so only the services are asked for.
    let asked = api.asked.recv().await.unwrap();
    assert_eq!(asked, "watch /api/v1/services");
    // It is open by now.
    api.engine.note_kubernetes(|now| now.ports = vec![port]);
    let asked = api.asked.recv().await.unwrap();
    let (path, change) = asked.split_once(' ').unwrap();
    assert_eq!(path, "/api/v1/namespaces/default/services/web/status");
    let change: Value = serde_json::from_str(change).unwrap();
    assert_eq!(change["metadata"]["uid"], "9");
    let address = &change["status"]["loadBalancer"]["ingress"];
    assert_eq!(*address, json!([{ "hostname": "localhost" }]));

    let services = api.engine.services();
    let now = services.borrow().clone();
    assert!(now.known && now.now);
    assert_eq!(now.sites[0].namespace.as_deref(), Some("default"));

    // Frozen, the services are there still: a connection to one has the engine go on.
    freeze(&api.engine).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(services.borrow().now && !cluster.ways().borrow().is_empty());

    api.engine.note_kubernetes(|now| now.wanted = true);
    api.engine
        .note_kubernetes(|now| now.cluster.state = State::Off);
    let mut ways = cluster.ways();
    ways.wait_for(Vec::is_empty).await.unwrap();
    // As while it starts again. Once it is turned off nothing is left of them.
    let now = services.borrow().clone();
    assert!(!now.now && now.sites.len() == 1);
    api.engine.note_kubernetes(|now| now.wanted = false);
    let mut services = services;
    let is_gone = |now: &crate::engine::Services| now.sites.is_empty() && !now.known;
    services.wait_for(is_gone).await.unwrap();
}

/// Its API ends a moment before it, which is not to be taken for one that is only asked again.
#[tokio::test(flavor = "multi_thread")]
async fn no_port_stays_when_the_cluster_ends_after_its_api() {
    let engine = Engine::new(Arc::new(FakeBackend::default()));
    engine.machine().await.unwrap();
    engine.note_kubernetes(|now| now.cluster.state = State::On);
    let cluster = Arc::new(Cluster::default());
    let port = PortHere {
        service: "9".into(),
        namespace: "default".into(),
        name: "web".into(),
        port: 80,
        here: 8080,
        protocol: Protocol::Tcp,
        lost: None,
    };
    let wanted = ways::Wanted { port, node: None };
    cluster.ways.send_replace(vec![wanted]);
    tokio::spawn(ways::keep(engine.clone(), cluster.clone()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut ways = cluster.ways();
    assert!(!ways.borrow().is_empty(), "as long as it is on");

    engine.note_kubernetes(|now| now.cluster.state = State::Off);
    let none = ways.wait_for(Vec::is_empty);
    let none = tokio::time::timeout(Duration::from_secs(2), none).await;
    none.expect("at once").unwrap();
}

/// To ask it would have it go on, by the daemon's own doing and for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_cluster_is_not_asked_for_its_services() {
    let mut api = FakeApi::new().await;
    let engine = api.engine.clone();
    engine.note_kubernetes(|now| now.cluster.paused = true);
    let cluster = Arc::new(Cluster::default());
    tokio::spawn(ways::keep(engine.clone(), cluster.clone()));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(api.asked.try_recv().is_err());

    engine.note_kubernetes(|now| now.cluster.paused = false);
    let asked = api.asked.recv().await.unwrap();
    assert_eq!(asked, "watch /api/v1/services");
    // Who comes to see what runs has it go on, and is told.
    engine.note_kubernetes(|now| now.cluster.paused = true);
    let mut client = Client::new(&engine, &cluster);
    client.until(|now| now.known).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frozen_engine_goes_on_for_who_looks() {
    let api = FakeApi::new().await;
    freeze(&api.engine).await;
    let cluster = Arc::new(Cluster::default());
    let mut client = Client::new(&api.engine, &cluster);
    client.until(|now| now.known).await;
    // What is seen stays while it freezes again.
    freeze(&api.engine).await;
    let deleted = delete_pod(&api.engine, "default", "other", "1").await;
    deleted.unwrap();
    assert_eq!(*api.engine.state().borrow(), EngineState::Running);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pod_is_deleted_only_if_it_is_the_one_that_was_meant() {
    let mut api = FakeApi::new().await;
    let engine = &api.engine;
    // Another one has its name by now.
    delete_pod(engine, "default", "other", "1").await.unwrap();
    let asked = api.asked.recv().await.unwrap();
    let (path, options) = asked.split_once(' ').unwrap();
    assert_eq!(path, "/api/v1/namespaces/default/pods/other");
    let options: Value = serde_json::from_str(options).unwrap();
    assert_eq!(options["preconditions"]["uid"], "1");

    let refused = delete_pod(engine, "default", "one", "1").await.unwrap_err();
    assert_eq!(refused.to_string(), "you <U+001B>[2J may not");
    for name in ["", "..", "a/b", "a?b", "a b"] {
        let refused = delete_pod(engine, "default", name, "1").await.unwrap_err();
        assert!(refused.to_string().contains("such a name"), "{name}");
        assert!(delete_pod(engine, name, "one", "1").await.is_err());
    }
    engine.note_kubernetes(|now| now.cluster.state = State::Off);
    let refused = delete_pod(engine, "default", "one", "1").await.unwrap_err();
    assert!(refused.to_string().contains("not on"), "{refused}");
}

#[test]
fn what_a_state_means() {
    let level = |change: &dyn Fn(&mut Value)| {
        let mut object = a_pod("one", "1");
        change(&mut object);
        let (_, pod) = pod(&object, None).unwrap();
        (pod.level, pod.why)
    };
    let waits = |reason: &str| {
        let state = json!({ "waiting": { "reason": reason, "message": "Back-off" } });
        level(&|pod| {
            pod["status"]["containerStatuses"][0]["ready"] = false.into();
            pod["status"]["containerStatuses"][0]["state"] = state.clone();
        })
    };
    assert_eq!(level(&|_| {}), (Level::Running, None));
    let failing = (Level::Failing, Some("Back-off".to_owned()));
    assert_eq!(waits("ImagePullBackOff"), failing);
    assert_eq!(waits("CrashLoopBackOff"), failing);
    assert_eq!(waits("ContainerCreating"), (Level::Waiting, None));
    let goes = level(&|pod| pod["metadata"]["deletionTimestamp"] = json!("2026-12-25T00:00:10Z"));
    assert_eq!(goes, (Level::Waiting, None));
    let done = level(&|pod| pod["status"]["phase"] = json!("Succeeded"));
    assert_eq!(done, (Level::Done, None));
    let nowhere = level(&|pod| {
        pod["status"] = json!({ "phase": "Pending", "conditions": [{
            "type": "PodScheduled", "status": "False", "reason": "Unschedulable",
            "message": "Insufficient memory",
        }] });
    });
    let why = Some("Insufficient memory".to_owned());
    assert_eq!(nowhere, (Level::Failing, why));
    // Nothing of it is as it should be.
    assert_eq!(pod(&json!({ "metadata": [] }), None), None);
}

#[test]
fn who_makes_another_one() {
    let of = |owner: Value, hash: Value| {
        owner_of(&json!({ "ownerReferences": [owner], "labels": { "pod-template-hash": hash } }))
    };
    let set = json!({ "kind": "ReplicaSet", "name": "web-7d9f", "controller": true });
    let (kind, name) = of(set.clone(), json!("7d9f")).unwrap();
    assert_eq!((&*kind, &*name), ("Deployment", "web"));
    let (kind, name) = of(set, Value::Null).unwrap();
    assert_eq!((&*kind, &*name), ("ReplicaSet", "web-7d9f"));
    let other = json!({ "kind": "Thing", "name": "x" });
    assert_eq!(of(other, Value::Null), None);
}

fn owner_of(about: &Value) -> Option<(String, String)> {
    owner(about).map(|owner| (owner.kind, owner.name))
}

/// The same against a real cluster, whose kubeconfig `HIDECORE_TEST_KUBECONFIG` names. It makes
/// a pod there and deletes it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a cluster"]
async fn a_real_cluster_says_what_is_read_here() {
    let kubeconfig = std::env::var("HIDECORE_TEST_KUBECONFIG").unwrap();
    let kubeconfig = std::fs::read_to_string(kubeconfig).unwrap();
    let engine = world(
        SocketAddr::from(([127, 0, 0, 1], 6443)),
        Credentials::of(&kubeconfig).unwrap(),
    )
    .await;
    let cluster = Arc::new(Cluster::default());
    let mut client = Client::new(&engine, &cluster);
    let now = client.until(|now| now.known).await;
    let api = now.services.iter().find(|one| one.name == "kubernetes");
    let api = api.expect("every cluster has it");
    assert!(api.system && api.ports[0].port == 443 && api.kind == "ClusterIP");
    println!("{now:#?}");

    let mut asks = Api::connect(&engine, &Way::to(&engine).await.unwrap(), false)
        .await
        .unwrap();
    let name = "hidecore-test";
    let new = json!({
        "metadata": { "name": name },
        "spec": { "containers": [{ "name": "app", "image": "no.such.registry.invalid/x" }] },
    });
    let path = "/api/v1/namespaces/default/pods";
    let made = asks.ask(Method::POST, path, new.to_string()).await.unwrap();
    assert!(made.status().is_success(), "{}", refusal(made).await);
    let find = |now: &Contents| now.pods.iter().find(|pod| pod.name == name).cloned();
    let fails = |now: &Contents| find(now).is_some_and(|pod| pod.level == Level::Failing);
    let pod = find(&client.until(fails).await).unwrap();
    println!("{pod:#?}");
    assert!(pod.why.is_some() && !pod.system && pod.owner.is_none());
    delete_pod(
        &engine,
        "default",
        name,
        "00000000-0000-0000-0000-000000000000",
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let same = find(&client.until(|_| true).await);
    assert_eq!(same.map(|pod| pod.id), Some(pod.id.clone()));
    delete_pod(&engine, "default", name, &pod.id).await.unwrap();
    client.until(|now| find(now).is_none()).await;
}
