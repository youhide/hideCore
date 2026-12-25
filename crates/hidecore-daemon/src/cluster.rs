//! What runs in the cluster (ADR 0038): asked of its API over a stream into the guest, and
//! heard from it as it changes. The key to it stays in this process.
//!
//! The API is not believed more than Docker is: what it says has limits, and what it calls
//! something is shown to the user.

pub mod ways;

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use hidecore_client::shown;
use hidecore_client::time::Time;
use hidecore_core::domains::PORT_LABEL;
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::kubernetes::{
    Contents, Credentials, Level, Owner, Pod, PodContainer, Service, ServicePort, State, is_system,
};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::{ServerMessage, encode};
use hidecore_platform::ipc::Stream;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1::{self, SendRequest};
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio_rustls::TlsConnector;

use self::ways::Wanted;
use crate::agent::Agent;
use crate::control::send;
use crate::engine::{Backend, Engine};

/// Every pod or service, at the most.
const MOST_BYTES: usize = 64 << 20;
/// One that changed.
const LONGEST_LINE: usize = 4 << 20;
/// How many of either are told of.
const MOST: usize = 5000;
/// How many containers of a pod, and ports of a service, are.
const MOST_IN_ONE: usize = 100;

/// How long the API may take to answer.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long after a connection broke the next one is tried.
const AGAIN: Duration = Duration::from_secs(1);

/// With the words that `kubectl` prints for a state, which no field of a pod has.
const AS_TABLE: &str = "application/json;as=Table;v=v1;g=meta.k8s.io";

/// What the feeds of all clients have in common: it is asked for while one is there.
#[derive(Default)]
pub struct Cluster {
    contents: watch::Sender<Contents>,
    asking: Mutex<Asking>,
    /// The ports that its services are to have here, whoever looks.
    ways: watch::Sender<Vec<Wanted>>,
}

impl Cluster {
    /// Follows them.
    pub fn ways(&self) -> watch::Receiver<Vec<Wanted>> {
        self.ways.subscribe()
    }
}

#[derive(Default)]
struct Asking {
    clients: usize,
    task: Option<AbortHandle>,
}

/// A client that looks.
struct Looking(Arc<Cluster>);

impl Looking {
    fn at<B: Backend>(cluster: &Arc<Cluster>, engine: &Arc<Engine<B>>) -> Self {
        let mut asking = cluster.asking.lock().expect("never poisoned");
        asking.clients += 1;
        if asking.task.is_none() {
            let task = tokio::spawn(keep(engine.clone(), Arc::downgrade(cluster)));
            asking.task = Some(task.abort_handle());
        }
        Self(cluster.clone())
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        let mut asking = self.0.asking.lock().expect("never poisoned");
        asking.clients -= 1;
        if asking.clients == 0 {
            if let Some(task) = asking.task.take() {
                task.abort();
            }
            // The next one to look is not to see how it was.
            self.0.contents.send_replace(Contents::default());
        }
    }
}

/// What runs now, and after each change, until the client leaves. One that is slow to read gets
/// the latest, not all that was in between.
pub async fn watch<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    cluster: &Arc<Cluster>,
) -> io::Result<()> {
    let looking = Looking::at(cluster, engine);
    let mut contents = looking.0.contents.subscribe();
    let mut more = [0];
    loop {
        let now = contents.borrow_and_update().clone();
        send(&mut client, &ServerMessage::Cluster(now)).await?;
        tokio::select! {
            changed = contents.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            // It has nothing more to say: this is it leaving.
            read = client.read(&mut more) => {
                return match read? {
                    0 => Ok(()),
                    _ => Err(io::Error::other("a request after watch")),
                };
            }
        }
    }
}

/// Deletes a pod, if it is still the one with this ID. One that is gone is as was asked.
pub async fn delete_pod<B: Backend>(
    engine: &Arc<Engine<B>>,
    namespace: &str,
    name: &str,
    id: &str,
) -> io::Result<()> {
    let path = path_to(namespace, "pods", name)?;
    let _activity = engine.activity();
    wake(engine).await?;
    if !is_on(engine) {
        return Err(io::Error::other("Kubernetes is not on"));
    }
    let mut api = Api::connect(engine, &Way::to(engine).await?, false).await?;
    let options = serde_json::json!({
        "apiVersion": "v1",
        "kind": "DeleteOptions",
        "preconditions": { "uid": id },
    });
    let answer = api.ask(Method::DELETE, &path, options.to_string()).await?;
    match answer.status() {
        // Gone, or another one has its name by now.
        StatusCode::NOT_FOUND | StatusCode::CONFLICT => Ok(()),
        status if status.is_success() => Ok(()),
        _ => Err(refusal(answer).await),
    }
}

/// Where the API has one of a kind.
fn path_to(namespace: &str, kind: &str, name: &str) -> io::Result<String> {
    // Kubernetes allows no other letters in either, and these change no path.
    let is_name = |name: &str| {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-.".contains(&byte);
        !name.is_empty() && name.bytes().all(plain) && name.bytes().any(|byte| byte != b'.')
    };
    if !is_name(namespace) || !is_name(name) {
        return Err(io::Error::other(format!(
            "none of the {kind} has such a name"
        )));
    }
    Ok(format!("/api/v1/namespaces/{namespace}/{kind}/{name}"))
}

fn is_on<B: Backend>(engine: &Engine<B>) -> bool {
    *engine.state().borrow() == EngineState::Running
        && engine.kubernetes().borrow().cluster.state == State::On
}

/// Waits until a cluster that stands still goes on, or is no more: to ask it anew would have it
/// go on, and nothing changes in it meanwhile.
async fn goes<B: Backend>(engine: &Engine<B>) {
    let mut kubernetes = engine.kubernetes();
    let _ = kubernetes.wait_for(|now| !now.cluster.paused).await;
}

/// Has a frozen engine go on, for somebody who wants to see what is in the cluster, or change it.
async fn wake<B: Backend>(engine: &Engine<B>) -> io::Result<()> {
    if *engine.state().borrow() == EngineState::Frozen {
        engine.connect_up(AGENT_PORT).await?;
    }
    Ok(())
}

/// Keeps `cluster` as the API says, for as long as this is not aborted.
async fn keep<B: Backend>(engine: Arc<Engine<B>>, cluster: std::sync::Weak<Cluster>) {
    let (mut state, mut kubernetes) = (engine.state(), engine.kubernetes());
    let tell = |contents: Contents| {
        if let Some(cluster) = cluster.upgrade() {
            cluster.contents.send_if_modified(|current| {
                let changed = *current != contents;
                *current = contents;
                changed
            });
        }
    };
    if let Err(error) = wake(&engine).await {
        log!("the engine does not go on for Kubernetes' pages: {error}");
    }
    let mut asked = false;
    loop {
        state.borrow_and_update();
        kubernetes.borrow_and_update();
        if !is_on(&engine) {
            tell(Contents::default());
            tokio::select! {
                _ = state.changed() => {}
                _ = kubernetes.changed() => {}
            }
            continue;
        }
        // The first time somebody has just come to see it.
        if std::mem::replace(&mut asked, true) && kubernetes.borrow().cluster.paused {
            goes(&engine).await;
            continue;
        }
        let off = async {
            let off = |now: &hidecore_core::kubernetes::Kubernetes| now.cluster.state != State::On;
            let _ = kubernetes.wait_for(off).await;
        };
        let problem = tokio::select! {
            ended = follow(&engine, &tell) => match ended {
                // One that ends every feed at once is not to be asked without a pause.
                Ok(()) => {
                    tokio::time::sleep(AGAIN).await;
                    continue;
                }
                Err(error) => error,
            },
            () = off => continue,
        };
        if !is_on(&engine) {
            continue;
        }
        log!("what runs in Kubernetes: {problem}");
        tell(Contents {
            problem: Some(shown(&problem.to_string())),
            ..Contents::default()
        });
        tokio::time::sleep(AGAIN).await;
    }
}

/// Tells what there is, now and as it changes. Good when the API would rather be asked anew.
async fn follow<B: Backend>(engine: &Arc<Engine<B>>, tell: &impl Fn(Contents)) -> io::Result<()> {
    let way = Way::to(engine).await?;
    let (mut pods, mut services) = tokio::try_join!(
        List::ask(engine, &way, "/api/v1/pods", pod),
        List::ask(engine, &way, "/api/v1/services", service),
    )?;
    loop {
        tell(Contents {
            known: true,
            pods: pods.all(),
            services: services.all(),
            problem: None,
        });
        let more = tokio::select! {
            more = pods.changed() => more?,
            more = services.changed() => more?,
        };
        if !more {
            return Ok(());
        }
    }
}

/// How the API is reached.
struct Way(Arc<ClientConfig>);

impl Way {
    async fn to<B: Backend>(engine: &Engine<B>) -> io::Result<Self> {
        let agent = engine.connect_running(AGENT_PORT).await?;
        let mut agent = Agent::greet(agent.ok_or_else(asleep)?).await?;
        agent.send(&HostMessage::KubernetesCredentials).await?;
        match agent.next().await? {
            AgentMessage::Kubernetes { credentials } => Self::by(&credentials),
            AgentMessage::Error { message } => Err(io::Error::other(message)),
            _ => Err(io::Error::other("an unexpected answer")),
        }
    }

    fn by(credentials: &Credentials) -> io::Result<Self> {
        // Never with what is in it.
        let wrong = || io::Error::other("the cluster's certificates cannot be read");
        let pem = |text: &str| BASE64_STANDARD.decode(text).map_err(|_| wrong());
        let mut roots = RootCertStore::empty();
        for root in CertificateDer::pem_slice_iter(&pem(&credentials.authority)?) {
            let root = root.map_err(|_| wrong())?;
            roots.add(root).map_err(|_| wrong())?;
        }
        let certificates = CertificateDer::pem_slice_iter(&pem(&credentials.certificate)?)
            .collect::<Result<_, _>>()
            .map_err(|_| wrong())?;
        let key = PrivateKeyDer::from_pem_slice(&pem(&credentials.key)?).map_err(|_| wrong())?;
        // As for the names' HTTPS: it does not leave the computer.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_client_auth_cert(certificates, key)
            .map_err(|_| wrong())?;
        Ok(Self(Arc::new(config)))
    }
}

fn asleep() -> io::Error {
    io::Error::other("hideCore is asleep")
}

/// A connection to the API.
struct Api(SendRequest<Full<Bytes>>);

impl Api {
    /// One that only `looks` keeps nothing from standing still.
    async fn connect<B: Backend>(engine: &Engine<B>, way: &Way, looks: bool) -> io::Result<Self> {
        let guest = engine.connect_running(STREAM_PORT).await?;
        let mut guest = guest.ok_or_else(asleep)?;
        let target = encode(&StreamTarget::KubernetesApi { looks }).map_err(io::Error::other)?;
        guest.write_all(&target).await?;
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let _ = hidecore_stream::relay(theirs, guest).await;
        });
        let name = ServerName::try_from("127.0.0.1").expect("an address");
        let connect = async {
            let tls = TlsConnector::from(way.0.clone()).connect(name, ours);
            let (api, connection) = http1::handshake(TokioIo::new(tls.await?))
                .await
                .map_err(io::Error::other)?;
            tokio::spawn(connection);
            Ok(Self(api))
        };
        tokio::time::timeout(PATIENCE, connect)
            .await
            .map_err(|_| late())?
    }

    async fn ask(
        &mut self,
        method: Method,
        path: &str,
        body: String,
    ) -> io::Result<Response<Incoming>> {
        let kind = match method {
            Method::PATCH => "application/merge-patch+json",
            _ => "application/json",
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1")
            .header(header::ACCEPT, AS_TABLE);
        if !body.is_empty() {
            request = request.header(header::CONTENT_TYPE, kind);
        }
        let request = request
            .body(Full::from(body))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        self.0.ready().await.map_err(io::Error::other)?;
        tokio::time::timeout(PATIENCE, self.0.send_request(request))
            .await
            .map_err(|_| late())?
            .map_err(io::Error::other)
    }
}

fn late() -> io::Error {
    let error = format!("it did not answer within {} s", PATIENCE.as_secs());
    io::Error::new(io::ErrorKind::TimedOut, error)
}

/// The whole of an answer that ends.
async fn whole(mut answer: Response<Incoming>, most: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let read = async {
        while let Some(frame) = answer.body_mut().frame().await {
            if let Ok(data) = frame.map_err(io::Error::other)?.into_data() {
                bytes.extend_from_slice(&data);
            }
            if bytes.len() > most {
                return Err(too_much());
            }
        }
        Ok(())
    };
    tokio::time::timeout(PATIENCE, read)
        .await
        .map_err(|_| late())??;
    Ok(bytes)
}

fn too_much() -> io::Error {
    let error = "the cluster answered with more than hideCore takes";
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// Why the API did not do what it was asked.
async fn refusal(answer: Response<Incoming>) -> io::Error {
    let status = answer.status();
    let said = whole(answer, 1 << 20).await.unwrap_or_default();
    let said: Value = serde_json::from_slice(&said).unwrap_or_default();
    io::Error::other(match said["message"].as_str() {
        Some(message) => shown(message),
        None => format!("the cluster answered {status}"),
    })
}

/// Reads one of a kind from what the API has of it and the state that it prints, with its ID.
type Read<T> = fn(&Value, Option<&str>) -> Option<(String, T)>;

/// All of a kind, by their IDs, and the answer that says what becomes of them.
struct List<T> {
    all: BTreeMap<String, T>,
    /// Where a state is among the cells of a row.
    column: Option<usize>,
    read: Read<T>,
    news: Response<Incoming>,
    /// What came of a line that is not whole.
    line: Vec<u8>,
    _api: Api,
}

impl<T: Clone + Named> List<T> {
    async fn ask<B: Backend>(
        engine: &Engine<B>,
        way: &Way,
        path: &str,
        read: Read<T>,
    ) -> io::Result<Self> {
        let mut api = Api::connect(engine, way, true).await?;
        let get = |more: &str| format!("{path}?includeObject=Object{more}");
        let answer = api.ask(Method::GET, &get(""), String::new()).await?;
        if !answer.status().is_success() {
            return Err(refusal(answer).await);
        }
        let table = whole(answer, MOST_BYTES).await?;
        let table: Value = serde_json::from_slice(&table).map_err(io::Error::other)?;
        let version = table["metadata"]["resourceVersion"].as_str();
        let version = version.filter(|version| {
            version.bytes().all(|byte| byte.is_ascii_alphanumeric()) && !version.is_empty()
        });
        let version = version.ok_or_else(|| io::Error::other("the cluster named no version"))?;
        let news = api
            .ask(
                Method::GET,
                &get(&format!("&watch=1&resourceVersion={version}")),
                String::new(),
            )
            .await?;
        if !news.status().is_success() {
            return Err(refusal(news).await);
        }
        let columns = table["columnDefinitions"].as_array();
        let mut list = Self {
            all: BTreeMap::new(),
            column: columns
                .and_then(|columns| columns.iter().position(|column| column["name"] == "Status")),
            read,
            news,
            line: Vec::new(),
            _api: api,
        };
        for row in rows(&table) {
            list.take(row, false);
        }
        Ok(list)
    }

    fn take(&mut self, row: &Value, gone: bool) {
        let state = self.column.and_then(|column| row["cells"][column].as_str());
        let Some((id, one)) = (self.read)(&row["object"], state) else {
            return;
        };
        if gone {
            self.all.remove(&id);
        } else if self.all.len() < MOST || self.all.contains_key(&id) {
            self.all.insert(id, one);
        }
    }

    fn all(&self) -> Vec<T> {
        let mut all: Vec<_> = self.all.values().cloned().collect();
        all.sort_by(|one, other| one.name().cmp(&other.name()));
        all
    }

    /// Waits for news. `false`: there is no more, and everything has to be asked for again.
    /// It can be given up, and loses nothing by it.
    async fn changed(&mut self) -> io::Result<bool> {
        let mut any = false;
        loop {
            while let Some(end) = self.line.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.line.drain(..=end).collect();
                let event: Value = serde_json::from_slice(&line).map_err(io::Error::other)?;
                match event["type"].as_str() {
                    Some(what @ ("ADDED" | "MODIFIED" | "DELETED")) => {
                        for row in rows(&event["object"]) {
                            self.take(row, what == "DELETED");
                        }
                        any = true;
                    }
                    Some("BOOKMARK") => {}
                    // Such as that it no longer knows what was since then.
                    _ => return Ok(false),
                }
            }
            if any {
                return Ok(true);
            }
            if self.line.len() > LONGEST_LINE {
                return Err(too_much());
            }
            match self.news.body_mut().frame().await {
                Some(frame) => {
                    if let Ok(data) = frame.map_err(io::Error::other)?.into_data() {
                        self.line.extend_from_slice(&data);
                    }
                }
                // It ends every now and then.
                None => return Ok(false),
            }
        }
    }
}

fn rows(table: &Value) -> impl Iterator<Item = &Value> {
    table["rows"].as_array().into_iter().flatten()
}

trait Named {
    fn name(&self) -> (&str, &str);
}

impl Named for Pod {
    fn name(&self) -> (&str, &str) {
        (&self.namespace, &self.name)
    }
}

impl Named for Service {
    fn name(&self) -> (&str, &str) {
        (&self.namespace, &self.name)
    }
}

/// A text of the API's, as it can be shown.
fn text(value: &Value) -> Option<String> {
    let text = value.as_str().filter(|text| !text.is_empty())?;
    Some(shown(text))
}

fn seconds(value: &Value) -> i64 {
    let time = value.as_str().unwrap_or_default();
    Time::parse(time).map_or(0, |time| time.secs)
}

fn number<T: TryFrom<u64>>(value: &Value) -> Option<T> {
    T::try_from(value.as_u64()?).ok()
}

fn each(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// What a container waits for when nothing is wrong with it.
const ON_ITS_WAY: [&str; 2] = ["ContainerCreating", "PodInitializing"];

fn pod(object: &Value, state: Option<&str>) -> Option<(String, Pod)> {
    let (about, status) = (&object["metadata"], &object["status"]);
    let id = text(&about["uid"])?;
    let namespace = text(&about["namespace"])?;
    let phase = status["phase"].as_str().unwrap_or("Unknown");
    let mut restarts = 0;
    let mut why = None;
    let mut failing = false;
    let mut all_ready = true;
    let mut containers = Vec::new();
    for (which, first) in [
        ("initContainerStatuses", true),
        ("containerStatuses", false),
    ] {
        for container in each(&status[which]) {
            let times = number::<u32>(&container["restartCount"]).unwrap_or(0);
            restarts = u32::saturating_add(restarts, times);
            let (waiting, ended) = (
                &container["state"]["waiting"],
                &container["state"]["terminated"],
            );
            let reason = waiting["reason"].as_str().unwrap_or("ContainerCreating");
            let stuck = waiting.is_object() && !ON_ITS_WAY.contains(&reason);
            let broken = ended["exitCode"].as_i64().is_some_and(|code| code != 0);
            if stuck || broken {
                failing = true;
                let said = [
                    &waiting["message"],
                    &ended["message"],
                    &container["lastState"]["terminated"]["message"],
                ];
                why = why.or_else(|| said.into_iter().find_map(text));
            }
            if first {
                continue;
            }
            let ready = container["ready"] == true;
            all_ready &= ready || ended["exitCode"] == 0;
            if containers.len() < MOST_IN_ONE {
                let docker = container["containerID"].as_str().unwrap_or_default();
                let docker = docker
                    .strip_prefix("docker://")
                    .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit()));
                containers.push(PodContainer {
                    name: text(&container["name"]).unwrap_or_default(),
                    image: text(&container["image"]).unwrap_or_default(),
                    id: docker.map(str::to_owned),
                    running: container["state"]["running"].is_object(),
                    ready,
                });
            }
        }
    }
    if containers.is_empty() {
        // Nothing was begun with them yet.
        let planned = each(&object["spec"]["containers"]).take(MOST_IN_ONE);
        containers.extend(planned.map(|container| PodContainer {
            name: text(&container["name"]).unwrap_or_default(),
            image: text(&container["image"]).unwrap_or_default(),
            id: None,
            running: false,
            ready: false,
        }));
        all_ready = false;
    }
    let nowhere = each(&status["conditions"]).find(|condition| {
        condition["type"] == "PodScheduled"
            && condition["status"] == "False"
            && condition["reason"] == "Unschedulable"
    });
    let level = if about["deletionTimestamp"].is_string() {
        Level::Waiting
    } else if phase == "Succeeded" {
        Level::Done
    } else if phase == "Failed" || failing || nowhere.is_some() {
        Level::Failing
    } else if phase == "Running" && all_ready {
        Level::Running
    } else {
        Level::Waiting
    };
    let why = why
        .or_else(|| text(&nowhere?["message"]))
        .or_else(|| text(&status["message"]))
        .filter(|_| level == Level::Failing);
    let pod = Pod {
        id: id.clone(),
        name: text(&about["name"])?,
        state: shown(state.unwrap_or(phase)),
        level,
        why,
        system: is_system(&namespace),
        namespace,
        restarts,
        created: seconds(&about["creationTimestamp"]),
        owner: owner(about),
        containers,
    };
    Some((id, pod))
}

/// What looks after a pod: of a deployment, not of what that has made for it.
fn owner(about: &Value) -> Option<Owner> {
    let owner = each(&about["ownerReferences"]).find(|owner| owner["controller"] == true)?;
    let (mut kind, mut name) = (text(&owner["kind"])?, text(&owner["name"])?);
    let made = about["labels"]["pod-template-hash"].as_str();
    if kind == "ReplicaSet"
        && let Some(hash) = made
        && let Some(deployment) = name
            .strip_suffix(hash)
            .and_then(|name| name.strip_suffix('-'))
    {
        (kind, name) = ("Deployment".to_owned(), deployment.to_owned());
    }
    Some(Owner { kind, name })
}

fn service(object: &Value, _: Option<&str>) -> Option<(String, Service)> {
    let (about, spec) = (&object["metadata"], &object["spec"]);
    let id = text(&about["uid"])?;
    let (namespace, name) = (text(&about["namespace"])?, text(&about["name"])?);
    let ports = each(&spec["ports"]).take(MOST_IN_ONE).filter_map(|port| {
        Some(ServicePort {
            name: text(&port["name"]),
            port: number(&port["port"])?,
            protocol: text(&port["protocol"]).unwrap_or_else(|| "TCP".to_owned()),
            node_port: number(&port["nodePort"]).filter(|port| *port != 0),
        })
    });
    let service = Service {
        id: id.clone(),
        kind: text(&spec["type"]).unwrap_or_else(|| "ClusterIP".to_owned()),
        address: text(&spec["clusterIP"]).filter(|address| address != "None"),
        ports: ports.collect(),
        pages: text(&about["labels"][PORT_LABEL]),
        // The way to the API itself is in the user's namespace, and is not theirs.
        system: is_system(&namespace) || (namespace == "default" && name == "kubernetes"),
        created: seconds(&about["creationTimestamp"]),
        namespace,
        name,
    };
    Some((id, service))
}

#[cfg(test)]
mod tests;
