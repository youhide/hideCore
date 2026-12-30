//! The control socket: the CLI's and the app's way in ([`hidecore_core::protocol`]).

use std::io;
use std::sync::Arc;

use hidecore_core::guest::{HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::{
    ClientMessage, FrameDecoder, FrameError, PROTOCOL_VERSION, ServerMessage, encode,
};
use hidecore_platform::ipc::{Listener, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

use crate::cluster;
use crate::compact;
use crate::computers::Computers;
use crate::engine::{Backend, Engine};
use crate::kubernetes::{self, Here};
use crate::machines::{self, ForMachines};
use crate::volumes;

/// Tells `quit` when a client wants the daemon to end. `host` is what machines
/// get as they start.
pub async fn serve<B: Backend>(
    mut listener: Listener,
    engine: Arc<Engine<B>>,
    quit: Arc<Notify>,
    host: Arc<ForMachines>,
    here: Arc<Here>,
) {
    loop {
        match listener.accept().await {
            Ok(client) => {
                let (engine, quit) = (engine.clone(), quit.clone());
                let (host, here) = (host.clone(), here.clone());
                tokio::spawn(async move {
                    if let Err(error) = session(client, &engine, &quit, &host, &here).await {
                        log!("control connection: {error}");
                    }
                });
            }
            Err(error) => {
                log!("the control socket: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn session<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    quit: &Notify,
    host: &ForMachines,
    here: &Here,
) -> io::Result<()> {
    let mut decoder = FrameDecoder::new();
    let mut buffer = vec![0; 16 * 1024];
    let mut greeted = false;
    loop {
        let read = client.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
        loop {
            let message = match decoder.next_message::<ClientMessage>() {
                Ok(Some(message)) => message,
                Ok(None) => break,
                // From a client of another version, which goes on without what it asked for.
                Err(FrameError::Json(_)) => {
                    let message = "this hideCore does not know what it was asked".to_owned();
                    send(&mut client, &ServerMessage::Error { message }).await?;
                    continue;
                }
                Err(error) => return Err(io::Error::other(error)),
            };
            let reply = match message {
                ClientMessage::Hello { version, .. } if version == PROTOCOL_VERSION => {
                    greeted = true;
                    ServerMessage::Hello {
                        version: PROTOCOL_VERSION,
                        server: format!("hidecored {}", env!("CARGO_PKG_VERSION")),
                    }
                }
                ClientMessage::Hello { version, .. } => ServerMessage::Error {
                    message: format!(
                        "this client speaks protocol {version}, the daemon {PROTOCOL_VERSION}"
                    ),
                },
                _ if !greeted => ServerMessage::Error {
                    message: "say hello first".into(),
                },
                ClientMessage::Status => ServerMessage::Status(engine.full_status().await.into()),
                ClientMessage::Costs => ServerMessage::Costs(engine.costs().await),
                ClientMessage::Start => result(engine.machine().await.map(drop)),
                ClientMessage::Stop => result(engine.put_to_sleep().await),
                ClientMessage::Quit => {
                    if let Err(error) = engine.may_end() {
                        send(&mut client, &result(Err(error))).await?;
                        continue;
                    }
                    let sent = send(&mut client, &ServerMessage::Done).await;
                    quit.notify_one();
                    return sent;
                }
                ClientMessage::Watch => return watch(client, engine).await,
                ClientMessage::Files { place, wake } => {
                    let target = StreamTarget::Files { place };
                    return ask_agent(client, engine, target, wake).await;
                }
                ClientMessage::Volume { job } => {
                    let target = StreamTarget::Volume { job };
                    return ask_agent(client, engine, target, true).await;
                }
                ClientMessage::Machines => ServerMessage::Machines {
                    machines: engine.machines().borrow().clone(),
                },
                ClientMessage::NewMachine { machine } => {
                    return machines::make(client, engine, machine, host).await;
                }
                ClientMessage::NewComputer { computer } => {
                    return machines::make_computer(client, engine, computer, host).await;
                }
                ClientMessage::MachineJob { job } => {
                    return machines::work(client, engine, job, host).await;
                }
                ClientMessage::MeasureMachine { name } => {
                    match machines::measure(engine, name, host).await {
                        Ok(measured) => ServerMessage::Measured(measured),
                        Err(error) => ServerMessage::Error {
                            message: error.to_string(),
                        },
                    }
                }
                ClientMessage::ForgetSnapshot { name, snapshot } => {
                    let forget = HostMessage::ForgetSnapshot { name, snapshot };
                    result(machines::ask(engine, forget).await)
                }
                ClientMessage::SnapshotJob { job } => {
                    return volumes::work(client, engine, job, &host.disk).await;
                }
                ClientMessage::KeptVolumes => or_error(volumes::kept(engine).await),
                ClientMessage::VolumeSizes => or_error(volumes::sizes(engine).await),
                ClientMessage::VolumeNow { volume } => {
                    or_error(volumes::now(engine, volume, &host.disk).await)
                }
                ClientMessage::ForgetVolumeSnapshot { volume, snapshot } => {
                    let forget = HostMessage::ForgetVolumeSnapshot { volume, snapshot };
                    result(machines::ask(engine, forget).await)
                }
                ClientMessage::StartMachine { name } => {
                    result(machines::ask(engine, host.start(&name)).await)
                }
                ClientMessage::StopMachine { name } => {
                    let stop = HostMessage::StopMachine {
                        name,
                        asleep: false,
                    };
                    result(machines::ask(engine, stop).await)
                }
                ClientMessage::SetMachine { name, choices } => {
                    let choices = host.choices(choices);
                    match engine.may_choose(&name, &choices) {
                        Ok(()) => {
                            let set = HostMessage::SetMachine { name, choices };
                            result(machines::ask(engine, set).await)
                        }
                        Err(error) => result(Err(error)),
                    }
                }
                ClientMessage::DeleteMachine { name } => {
                    let delete = HostMessage::DeleteMachine { name: name.clone() };
                    let deleted = machines::ask(engine, delete).await;
                    result(deleted.and_then(|()| engine.allow_commands(&name, false)))
                }
                ClientMessage::AllowCommands { name, on } => {
                    result(engine.allow_commands(&name, on))
                }
                ClientMessage::OrderComputer { name, order } => match computers(engine) {
                    Ok(computers) => result(computers.order(&name, order).await),
                    Err(error) => result(Err(error)),
                },
                ClientMessage::SetComputer { name, choices } => {
                    result(computers(engine).and_then(|all| all.set(&name, choices)))
                }
                ClientMessage::DeleteComputer { name } => {
                    result(computers(engine).and_then(|all| all.delete(&name)))
                }
                ClientMessage::TurnOnKubernetes => {
                    return kubernetes::turn_on(client, engine, here).await;
                }
                ClientMessage::TurnOffKubernetes => {
                    result(kubernetes::turn_off(engine, here).await)
                }
                ClientMessage::KubernetesRoom => match kubernetes::room(engine, here).await {
                    Ok(room) => ServerMessage::KubernetesRoom { room },
                    Err(error) => ServerMessage::Error {
                        message: error.to_string(),
                    },
                },
                ClientMessage::WatchKubernetes => {
                    return cluster::watch(client, engine, &here.cluster).await;
                }
                ClientMessage::DeletePod {
                    namespace,
                    name,
                    id,
                } => result(cluster::delete_pod(engine, &namespace, &name, &id).await),
                ClientMessage::DeleteKubernetes => result(kubernetes::delete(engine, here).await),
                ClientMessage::WantUsb { on } => result(here.usb.want(engine, on).await),
                ClientMessage::GiveDevice { id, given } => {
                    result(here.usb.give(engine, id, given).await)
                }
                ClientMessage::Disk => match compact::disk_use(engine).await {
                    Ok(disk) => ServerMessage::Disk(disk),
                    Err(error) => result(Err(error)),
                },
                ClientMessage::Compact { copy } => {
                    return compact::serve(client, engine, copy).await;
                }
                ClientMessage::Ssh { machine } => {
                    return machines::ssh(client, engine, machine, host).await;
                }
                ClientMessage::Session { session } => {
                    return machines::session(client, engine, session, host).await;
                }
            };
            send(&mut client, &reply).await?;
        }
    }
}

fn computers<B: Backend>(engine: &Engine<B>) -> io::Result<&Arc<Computers>> {
    let none = || io::Error::other("whole computers are not there on Windows yet");
    engine.computers.get().ok_or_else(none)
}

/// The engine's status now and after each change, until the client leaves. A
/// client slow to read gets the latest state, not every one in between.
async fn watch<B: Backend>(mut client: Stream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let mut state = engine.state();
    let mut machines = engine.machines();
    let mut lost_ports = engine.lost_ports();
    let mut no_windows = engine.no_windows();
    let mut trouble = engine.machines_trouble();
    let mut room = engine.room();
    let mut kubernetes = engine.kubernetes();
    let mut usb = engine.usb();
    let mut aside = engine.aside();
    let mut waits = engine.waits();
    // Without any, the end of the channel is not to be mistaken for news.
    let (_none, no_computers) = tokio::sync::watch::channel(Vec::new());
    let computers = engine.computers.get().map(|computers| computers.all());
    let mut computers = computers.unwrap_or(no_computers);
    let mut more = [0];
    loop {
        state.borrow_and_update();
        machines.borrow_and_update();
        lost_ports.borrow_and_update();
        no_windows.borrow_and_update();
        trouble.borrow_and_update();
        room.borrow_and_update();
        kubernetes.borrow_and_update();
        usb.borrow_and_update();
        aside.borrow_and_update();
        waits.borrow_and_update();
        computers.borrow_and_update();
        send(&mut client, &ServerMessage::Status(engine.status().into())).await?;
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = machines.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = lost_ports.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = no_windows.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = trouble.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = room.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = kubernetes.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = usb.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = aside.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = waits.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            changed = computers.changed() => {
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

/// Joins the client to the guest's agent, which reads files (ADR 0020) or
/// copies a volume (ADR 0044), until either leaves or the VM stops. Like
/// watching, it is not use, unless `wake` says so.
async fn ask_agent<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    target: StreamTarget,
    wake: bool,
) -> io::Result<()> {
    let mut state = engine.state();
    let _activity = wake.then(|| engine.activity());
    let guest = if wake {
        engine.connect(STREAM_PORT).await.map(Some)
    } else {
        engine.connect_running(STREAM_PORT).await
    };
    let mut guest = match guest {
        Ok(Some(guest)) => guest,
        no => {
            let message = match no {
                Err(error) => error.to_string(),
                Ok(_) => "hideCore is asleep".into(),
            };
            return send(&mut client, &ServerMessage::Error { message }).await;
        }
    };
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    send(&mut client, &ServerMessage::Done).await?;
    tokio::select! {
        result = hidecore_stream::relay(client, guest) => match result {
            // A client that has seen enough, or a guest that powered off.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(())
            }
            result => result,
        },
        _ = state.wait_for(|state| *state == EngineState::Stopped) => Ok(()),
    }
}

pub async fn send(client: &mut Stream, message: &ServerMessage) -> io::Result<()> {
    client
        .write_all(&encode(message).map_err(io::Error::other)?)
        .await
}

fn result(outcome: io::Result<()>) -> ServerMessage {
    or_error(outcome.map(|()| ServerMessage::Done))
}

fn or_error(outcome: io::Result<ServerMessage>) -> ServerMessage {
    outcome.unwrap_or_else(|error| ServerMessage::Error {
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hidecore_core::files::Place;
    use hidecore_core::machine::{Choices, NewMachine, Progress, Session};
    use hidecore_core::paths::Paths;
    use hidecore_core::volumes::VolumeJob;
    use hidecore_core::volumes::{Quiet, SnapshotJob};
    use hidecore_platform::ipc;

    use super::*;
    use crate::engine::tests::FakeBackend;

    async fn next(client: &mut Stream, decoder: &mut FrameDecoder) -> ServerMessage {
        let mut buffer = [0; 1024];
        loop {
            if let Some(message) = decoder.next_message().expect("decodes") {
                return message;
            }
            let read = client.read(&mut buffer).await.expect("reads");
            assert_ne!(read, 0, "closed");
            decoder.push(&buffer[..read]);
        }
    }

    /// For what has nothing to do with Kubernetes.
    fn nowhere() -> Here {
        let paths = Paths::for_home(std::path::Path::new("/nonexistent"));
        let usb = Arc::new(crate::usb::Ports::new(paths.clone(), Default::default()));
        Here::new(paths, None, &Default::default(), usb)
    }

    /// Asks one thing on a connection of its own.
    async fn ask(
        engine: &Arc<Engine<Arc<FakeBackend>>>,
        message: &ClientMessage,
    ) -> (Stream, FrameDecoder, ServerMessage) {
        let (mut client, server) = ipc::pair().expect("a pair");
        let engine = engine.clone();
        tokio::spawn(async move {
            session(
                server,
                &engine,
                &Notify::new(),
                &ForMachines::default(),
                &nowhere(),
            )
            .await
        });
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: "test".into(),
        };
        for message in [&hello, message] {
            let frame = encode(message).expect("encodes");
            client.write_all(&frame).await.expect("writes");
        }
        let mut decoder = FrameDecoder::new();
        next(&mut client, &mut decoder).await;
        let reply = next(&mut client, &mut decoder).await;
        (client, decoder, reply)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_it_does_not_know_is_answered_and_the_rest_goes_on() {
        let (mut client, server) = ipc::pair().expect("a pair");
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        tokio::spawn(async move {
            let machines = ForMachines::default();
            session(server, &engine, &Notify::new(), &machines, &nowhere()).await
        });
        let mut decoder = FrameDecoder::new();
        let newer = serde_json::json!({ "type": "from_tomorrow", "what": 1 });
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: "test".into(),
        };
        let frames = [
            encode(&hello).expect("encodes"),
            encode(&newer).expect("encodes"),
            encode(&ClientMessage::Status).expect("encodes"),
        ];
        client.write_all(&frames.concat()).await.expect("writes");
        next(&mut client, &mut decoder).await;
        let said = next(&mut client, &mut decoder).await;
        assert!(matches!(said, ServerMessage::Error { .. }), "{said:?}");
        let status = next(&mut client, &mut decoder).await;
        assert!(matches!(status, ServerMessage::Status(_)), "{status:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn machines_are_made_and_entered_through_the_guest() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        // Listing them does not start the VM.
        let (_, _, reply) = ask(&engine, &ClientMessage::Machines).await;
        assert_eq!(reply, ServerMessage::Machines { machines: vec![] });
        assert_eq!(engine.status().state, EngineState::Stopped);

        let machine = NewMachine {
            name: "ubuntu".into(),
            distro: "ubuntu".into(),
            release: "26.04".into(),
            user: "ana".into(),
            zone: None,
            choices: Choices::default(),
        };
        let new = ClientMessage::NewMachine { machine };
        let (mut client, mut decoder, reply) = ask(&engine, &new).await;
        let step = Progress::Step {
            text: "ubuntu".into(),
        };
        assert_eq!(reply, ServerMessage::Progress { progress: step });
        assert_eq!(
            next(&mut client, &mut decoder).await,
            ServerMessage::Progress {
                progress: Progress::Done
            }
        );

        let enter = |machine: &str| ClientMessage::Session {
            session: Session {
                machine: machine.into(),
                root: false,
                command: vec![],
                folder: None,
                terminal: None,
            },
        };
        let (mut client, _, reply) = ask(&engine, &enter("ubuntu")).await;
        assert_eq!(reply, ServerMessage::Done);
        client.write_all(b"ping").await.expect("writes");
        let mut echoed = [0; 4];
        client.read_exact(&mut echoed).await.expect("reads");
        assert_eq!(&echoed, b"ping");
        assert!(engine.quiet_for().is_none(), "a shell is use");

        let (_, _, reply) = ask(&engine, &enter("none")).await;
        let message = "no machine called none".to_owned();
        assert_eq!(reply, ServerMessage::Error { message });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_was_stopped_for_a_snapshot_starts_again_though_the_client_left() {
        // Of the second it leaves in the middle of a word.
        for volume in ["db", "talks"] {
            let engine = Engine::new(Arc::new(FakeBackend::default()));
            let job = SnapshotJob::Take {
                volume: volume.into(),
                snapshot: "then".into(),
                quiet: Quiet::Stop,
            };
            let (client, _, reply) = ask(&engine, &ClientMessage::SnapshotJob { job }).await;
            assert!(matches!(reply, ServerMessage::Progress { .. }), "{reply:?}");
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(client);
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                engine.quiet_for().is_none(),
                "{volume}: it would go to sleep"
            );
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            while engine.quiet_for().is_none() {
                assert!(tokio::time::Instant::now() < deadline, "{volume}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn files_come_from_the_guest_and_do_not_wake_it() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let open = async |wake| {
            let place = Place::Volume { name: "db".into() };
            let (client, _, reply) = ask(&engine, &ClientMessage::Files { place, wake }).await;
            (client, reply)
        };
        let (_, asleep) = open(false).await;
        assert!(matches!(asleep, ServerMessage::Error { .. }));
        assert_eq!(engine.status().state, EngineState::Stopped);

        engine.machine().await.expect("boots");
        let (mut client, reply) = open(false).await;
        assert_eq!(reply, ServerMessage::Done);
        // The guest in these tests says back what it hears.
        client.write_all(b"ping").await.expect("writes");
        let mut echoed = [0; 4];
        client.read_exact(&mut echoed).await.expect("reads");
        assert_eq!(&echoed, b"ping");
        assert!(engine.quiet_for().is_some(), "looking is not use");
        engine.stop().await.expect("stops");
        assert_eq!(client.read(&mut [0; 8]).await.expect("reads"), 0);

        // So is copying a volume, all along.
        let volume = "db".to_owned();
        let job = VolumeJob::Read {
            volume,
            gzip: false,
        };
        let (copying, _, reply) = ask(&engine, &ClientMessage::Volume { job }).await;
        assert_eq!(reply, ServerMessage::Done);
        assert_eq!(engine.status().state, EngineState::Running);
        assert!(engine.quiet_for().is_none());
        drop(copying);

        // Saving a copy is use.
        let (copying, reply) = open(true).await;
        assert_eq!(reply, ServerMessage::Done);
        assert_eq!(engine.status().state, EngineState::Running);
        assert!(engine.quiet_for().is_none());
        drop(copying);
        while engine.quiet_for().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn quitting_is_answered_first_and_only_after_a_hello() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let (mut client, server) = ipc::pair().expect("a pair");
        let quit = Arc::new(Notify::new());
        tokio::spawn({
            let quit = quit.clone();
            async move { session(server, &engine, &quit, &ForMachines::default(), &nowhere()).await }
        });
        let mut decoder = FrameDecoder::new();
        let mut ask = async |message| {
            let frame = encode(&message).expect("encodes");
            client.write_all(&frame).await.expect("writes");
            next(&mut client, &mut decoder).await
        };
        let refused = ask(ClientMessage::Quit).await;
        assert!(matches!(refused, ServerMessage::Error { .. }));
        ask(ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: "test".into(),
        })
        .await;
        assert_eq!(ask(ClientMessage::Quit).await, ServerMessage::Done);
        quit.notified().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_watcher_hears_each_change() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let (mut client, server) = ipc::pair().expect("a pair");
        let session = tokio::spawn({
            let engine = engine.clone();
            async move {
                session(
                    server,
                    &engine,
                    &Notify::new(),
                    &ForMachines::default(),
                    &nowhere(),
                )
                .await
            }
        });
        for message in [
            ClientMessage::Hello {
                version: PROTOCOL_VERSION,
                client: "test".into(),
            },
            ClientMessage::Watch,
        ] {
            let frame = encode(&message).expect("encodes");
            client.write_all(&frame).await.expect("writes");
        }
        let mut decoder = FrameDecoder::new();
        assert!(matches!(
            next(&mut client, &mut decoder).await,
            ServerMessage::Hello { .. }
        ));
        for (change, expected) in [
            (None, EngineState::Stopped),
            (Some(true), EngineState::Running),
            (Some(false), EngineState::Stopped),
        ] {
            match change {
                Some(true) => drop(engine.machine().await.expect("boots")),
                Some(false) => engine.stop().await.expect("stops"),
                None => {}
            }
            // States on the way may or may not be seen.
            while next(&mut client, &mut decoder).await
                != ServerMessage::Status(engine.status().into())
            {}
            assert_eq!(engine.status().state, expected);
        }
        assert!(engine.quiet_for().is_some(), "watching is not use");
        drop(client);
        session.await.expect("no panic").expect("ends cleanly");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_status_says_what_the_vm_costs_and_the_settings_in_use() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        *engine.config.lock().unwrap() = Some("[vm]\ncpus = 2\n".into());
        let (mut client, server) = ipc::pair().expect("a pair");
        tokio::spawn({
            let engine = engine.clone();
            async move {
                session(
                    server,
                    &engine,
                    &Notify::new(),
                    &ForMachines::default(),
                    &nowhere(),
                )
                .await
            }
        });
        let mut decoder = FrameDecoder::new();
        let mut ask = async |message| {
            let frame = encode(&message).expect("encodes");
            client.write_all(&frame).await.expect("writes");
            next(&mut client, &mut decoder).await
        };
        ask(ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: "test".into(),
        })
        .await;
        let ServerMessage::Status(asleep) = ask(ClientMessage::Status).await else {
            panic!("no status");
        };
        assert_eq!(asleep.vm, None);
        // It is not woken for this.
        let ServerMessage::Costs(costs) = ask(ClientMessage::Costs).await else {
            panic!("no costs");
        };
        assert_eq!(costs, hidecore_core::costs::Costs::default());
        assert_eq!(asleep.config.as_deref(), Some("[vm]\ncpus = 2\n"));
        engine.machine().await.expect("boots");
        let ServerMessage::Status(running) = ask(ClientMessage::Status).await else {
            panic!("no status");
        };
        assert_eq!(running.vm.expect("it runs").memory, 500 << 20);
        let ServerMessage::Costs(costs) = ask(ClientMessage::Costs).await else {
            panic!("no costs");
        };
        assert_eq!(costs.vm.expect("it runs").memory, 500 << 20);
        assert_eq!(costs.inside.expect("it answers").total, 4 << 30);
    }
}
